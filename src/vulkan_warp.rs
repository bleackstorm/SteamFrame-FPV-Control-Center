use anyhow::{anyhow, Context, Result};
use ash::vk;
use naga::back::spv;
use naga::front::wgsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};

/// Réglages d'amélioration d'image temps réel + stabilisation horizon + Stéréo 3D SBS sur GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuImageEnhanceParams {
    /// Décalage luminosité (`-0.5..=0.5`, défaut `0.0`).
    pub brightness: f32,
    /// Multiplicateur contraste (`0.5..=2.0`, défaut `1.0`).
    pub contrast: f32,
    /// Correction gamma (`0.5..=2.2`, défaut `1.0`).
    pub gamma: f32,
    /// Netteté adaptative CAS-lite (`0.0..=1.0`, défaut `0.0`).
    pub sharpness: f32,
    /// Angle de compensation de roulis horizon en radians (0.0 = désactivé).
    pub horizon_roll_rad: f32,
    /// Mode Caméra 3D Stéréo Side-by-Side (warp optique & horizon appliqués par moitié G/D).
    pub stereo_sbs: bool,
}

impl Default for GpuImageEnhanceParams {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            gamma: 1.0,
            sharpness: 0.0,
            horizon_roll_rad: 0.0,
            stereo_sbs: false,
        }
    }
}

/// Paramètres uniformes poussés au compute shader Vulkan via push constants (64 octets).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuWarpPushConstants {
    pub width: u32,
    pub height: u32,
    /// Bit 0 : NV12 ; Bit 1 : swap R/B ; Bit 2 : warp optique ; Bit 3 : Stereo SBS ; Bit 4 : CAS sharpness
    pub format_flags: u32,
    /// Stride plan Y (ou RGBA) en octets (0 = compact `width` pour NV12 ou `width*4` pour RGBA)
    pub src_stride_y: u32,
    pub k1: f32,
    pub k2: f32,
    pub fov_scale: f32,
    pub aspect: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub sharpness: f32,
    pub horizon_roll_rad: f32,
    /// Offset en octets du plan UV pour NV12 (0 = `width * height`)
    pub uv_offset_bytes: u32,
    /// Stride plan UV en octets pour NV12 (0 = `width`)
    pub src_stride_uv: u32,
    pub _pad3: u32,
}

impl GpuWarpPushConstants {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        width: u32,
        height: u32,
        is_nv12: bool,
        swap_rb: bool,
        k1: f32,
        k2: f32,
        fov_deg: f32,
        enhance: GpuImageEnhanceParams,
    ) -> Self {
        Self::with_strides(
            width, height, is_nv12, swap_rb, k1, k2, fov_deg, enhance, 0, 0, 0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_strides(
        width: u32,
        height: u32,
        is_nv12: bool,
        swap_rb: bool,
        k1: f32,
        k2: f32,
        fov_deg: f32,
        enhance: GpuImageEnhanceParams,
        src_stride_y: u32,
        uv_offset_bytes: u32,
        src_stride_uv: u32,
    ) -> Self {
        let warp_enabled =
            k1.abs() > 1e-4 || k2.abs() > 1e-4 || enhance.horizon_roll_rad.abs() > 1e-4;
        let sharp_enabled = enhance.sharpness > 1e-3;
        let mut flags = 0u32;
        if is_nv12 {
            flags |= 1;
        }
        if swap_rb {
            flags |= 2;
        }
        if warp_enabled {
            flags |= 4;
        }
        if enhance.stereo_sbs {
            flags |= 8;
        }
        if sharp_enabled {
            flags |= 16;
        }
        let effective_w = if enhance.stereo_sbs {
            (width / 2).max(1)
        } else {
            width.max(1)
        };
        let aspect = if height > 0 {
            effective_w as f32 / height as f32
        } else {
            16.0 / 9.0
        };
        let fov_scale = (fov_deg.clamp(60.0, 180.0) / 140.0).clamp(0.75, 1.15);
        Self {
            width,
            height,
            format_flags: flags,
            src_stride_y,
            k1,
            k2,
            fov_scale,
            aspect,
            brightness: enhance.brightness.clamp(-0.5, 0.5),
            contrast: enhance.contrast.clamp(0.5, 2.0),
            gamma: enhance.gamma.clamp(0.5, 2.2),
            sharpness: enhance.sharpness.clamp(0.0, 1.0),
            horizon_roll_rad: enhance.horizon_roll_rad.clamp(-0.8, 0.8),
            uv_offset_bytes,
            src_stride_uv,
            _pad3: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `GpuWarpPushConstants` est `#[repr(C)]` composé uniquement de u32/f32 sans padding non initialisé.
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self) as *const u8,
                std::mem::size_of::<Self>(),
            )
        }
    }
}

/// Shader WGSL de conversion NV12/RGBA -> RGBA/BGRA avec :
/// - Lecture stride-aware compatible buffers staging et DMA-BUF linéaires,
/// - Dé-distorsion optique radiale bilinéaire (`k1`, `k2`, FOV),
/// - Compensation de roulis horizon CRSF (rotation 2D),
/// - Support Stéréo 3D Side-by-Side (warp indépendant par moitié G/D sans fuite de bord),
/// - Amélioration d'image temps réel (CAS-lite netteté, luminosité, contraste, gamma).
const NV12_WARP_WGSL: &str = r#"
struct WarpParams {
    width: u32,
    height: u32,
    format_flags: u32,
    src_stride_y: u32,
    k1: f32,
    k2: f32,
    fov_scale: f32,
    aspect: f32,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    sharpness: f32,
    horizon_roll_rad: f32,
    uv_offset_bytes: u32,
    src_stride_uv: u32,
    _pad3: u32,
};

var<push_constant> params: WarpParams;

@group(0) @binding(0)
var<storage, read> src_words: array<u32>;

@group(0) @binding(1)
var dst_img: texture_storage_2d<rgba8unorm, write>;

fn read_byte(byte_idx: u32) -> f32 {
    let w = src_words[byte_idx >> 2u];
    let shift = (byte_idx & 3u) * 8u;
    return f32((w >> shift) & 0xFFu) / 255.0;
}

fn fetch_rgba(x: u32, y: u32) -> vec4<f32> {
    let stride = select(params.width * 4u, params.src_stride_y, params.src_stride_y > 0u);
    let byte_idx = y * stride + x * 4u;
    let w = src_words[byte_idx >> 2u];
    let r = f32(w & 0xFFu) / 255.0;
    let g = f32((w >> 8u) & 0xFFu) / 255.0;
    let b = f32((w >> 16u) & 0xFFu) / 255.0;
    let a = f32((w >> 24u) & 0xFFu) / 255.0;
    return vec4<f32>(r, g, b, a);
}

fn fetch_nv12(x: u32, y: u32) -> vec4<f32> {
    let stride_y = select(params.width, params.src_stride_y, params.src_stride_y > 0u);
    let uv_off = select(params.width * params.height, params.uv_offset_bytes, params.uv_offset_bytes > 0u);
    let stride_uv = select(params.width, params.src_stride_uv, params.src_stride_uv > 0u);

    let y_idx = y * stride_y + x;
    let y_val = read_byte(y_idx);
    let uv_base = uv_off + (y >> 1u) * stride_uv + ((x >> 1u) << 1u);
    let u_val = read_byte(uv_base) - 0.5;
    let v_val = read_byte(uv_base + 1u) - 0.5;

    // Conversion BT.709 (standard HD 720p/1080p OpenIPC / H.264 / H.265)
    let y_scaled = max(y_val - 0.062745, 0.0) * 1.164383;
    let r = clamp(y_scaled + 1.792741 * v_val, 0.0, 1.0);
    let g = clamp(y_scaled - 0.213249 * u_val - 0.532909 * v_val, 0.0, 1.0);
    let b = clamp(y_scaled + 2.112402 * u_val, 0.0, 1.0);
    return vec4<f32>(r, g, b, 1.0);
}

fn sample_pixel(x: u32, y: u32, is_nv12: bool) -> vec4<f32> {
    if (is_nv12) {
        return fetch_nv12(x, y);
    }
    return fetch_rgba(x, y);
}

fn sample_clamped_bilinear(src_u: f32, src_v: f32, min_x: u32, max_x: u32, is_nv12: bool) -> vec4<f32> {
    let u_clamped = clamp(src_u, f32(min_x), f32(max_x));
    let v_clamped = clamp(src_v, 0.0, f32(params.height - 1u));
    let x0 = u32(floor(u_clamped));
    let y0 = u32(floor(v_clamped));
    let x1 = min(x0 + 1u, max_x);
    let y1 = min(y0 + 1u, params.height - 1u);
    let fx = u_clamped - f32(x0);
    let fy = v_clamped - f32(y0);

    let c00 = sample_pixel(x0, y0, is_nv12);
    let c10 = sample_pixel(x1, y0, is_nv12);
    let c01 = sample_pixel(x0, y1, is_nv12);
    let c11 = sample_pixel(x1, y1, is_nv12);

    let top = mix(c00, c10, fx);
    let bot = mix(c01, c11, fx);
    return mix(top, bot, fy);
}

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let is_nv12 = (params.format_flags & 1u) != 0u;
    let swap_rb = (params.format_flags & 2u) != 0u;
    let warp_on = (params.format_flags & 4u) != 0u;
    let is_sbs = (params.format_flags & 8u) != 0u;
    let sharp_on = (params.format_flags & 16u) != 0u;

    // Domaine horizontal effectif (image entière ou moitié gauche/droite en Stéréo SBS)
    var min_x: u32 = 0u;
    var max_x: u32 = params.width - 1u;
    var region_w: u32 = params.width;
    if (is_sbs && params.width >= 2u) {
        let half_w = params.width >> 1u;
        if (gid.x < half_w) {
            min_x = 0u;
            max_x = half_w - 1u;
            region_w = half_w;
        } else {
            min_x = half_w;
            max_x = params.width - 1u;
            region_w = params.width - half_w;
        }
    }

    var color: vec4<f32>;
    var sample_x: u32 = gid.x;
    var sample_y: u32 = gid.y;

    if (!warp_on) {
        color = sample_pixel(gid.x, gid.y, is_nv12);
    } else {
        let fw = f32(region_w);
        let fh = f32(params.height);
        let local_x = f32(gid.x - min_x);
        var nx = ((local_x + 0.5) / fw) * 2.0 - 1.0;
        var ny = ((f32(gid.y) + 0.5) / fh) * 2.0 - 1.0;

        // Compensation de roulis horizon CRSF (rotation 2D compensée par l'aspect)
        if (abs(params.horizon_roll_rad) > 0.0001) {
            let ca = cos(params.horizon_roll_rad);
            let sa = sin(params.horizon_roll_rad);
            let ax = nx * params.aspect;
            let ay = ny;
            nx = (ax * ca - ay * sa) / max(params.aspect, 0.01);
            ny = ax * sa + ay * ca;
        }

        let max_a = max(params.aspect, 1.0);
        let rx = nx * (params.aspect / max_a);
        let ry = ny / max_a;
        let r2 = min(rx * rx + ry * ry, 1.5);
        let r4 = r2 * r2;

        let poly = clamp(1.0 + params.k1 * r2 + params.k2 * r4, 0.25, 2.5);
        let factor = poly / params.fov_scale;

        let src_u = f32(min_x) + clamp((nx * factor + 1.0) * 0.5, 0.0, 1.0) * (fw - 1.0);
        let src_v = clamp((ny * factor + 1.0) * 0.5, 0.0, 1.0) * (fh - 1.0);

        sample_x = u32(clamp(round(src_u), f32(min_x), f32(max_x)));
        sample_y = u32(clamp(round(src_v), 0.0, fh - 1.0));
        color = sample_clamped_bilinear(src_u, src_v, min_x, max_x, is_nv12);
    }

    // Netteté adaptative CAS-lite (unsharp mask 5-taps avec clamping anti-halo)
    if (sharp_on) {
        let xl = select(sample_x - 1u, min_x, sample_x <= min_x);
        let xr = min(sample_x + 1u, max_x);
        let yu = select(sample_y - 1u, 0u, sample_y == 0u);
        let yd = min(sample_y + 1u, params.height - 1u);

        let n_l = sample_pixel(xl, sample_y, is_nv12).rgb;
        let n_r = sample_pixel(xr, sample_y, is_nv12).rgb;
        let n_u = sample_pixel(sample_x, yu, is_nv12).rgb;
        let n_d = sample_pixel(sample_x, yd, is_nv12).rgb;

        let blur = (n_l + n_r + n_u + n_d) * 0.25;
        let lo = min(color.rgb, min(min(n_l, n_r), min(n_u, n_d)));
        let hi = max(color.rgb, max(max(n_l, n_r), max(n_u, n_d)));
        let sharp_rgb = color.rgb + (color.rgb - blur) * (params.sharpness * 1.4);
        // Borne anti-ringing proche du voisinage local
        let clamped = clamp(sharp_rgb, lo - vec3<f32>(0.08), hi + vec3<f32>(0.08));
        color = vec4<f32>(clamp(clamped, vec3<f32>(0.0), vec3<f32>(1.0)), color.a);
    }

    // Luminosité, contraste & correction gamma temps réel
    if (abs(params.brightness) > 0.001 || abs(params.contrast - 1.0) > 0.001 || abs(params.gamma - 1.0) > 0.001) {
        var rgb = (color.rgb - vec3<f32>(0.5)) * params.contrast + vec3<f32>(0.5 + params.brightness);
        rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        if (abs(params.gamma - 1.0) > 0.001) {
            let inv_g = 1.0 / max(params.gamma, 0.1);
            rgb = pow(rgb, vec3<f32>(inv_g));
        }
        color = vec4<f32>(rgb, color.a);
    }

    if (swap_rb) {
        color = vec4<f32>(color.b, color.g, color.r, color.a);
    }

    textureStore(dst_img, vec2<i32>(i32(gid.x), i32(gid.y)), color);
}
"#;

/// Compile le shader WGSL en mots SPIR-V (Vulkan 1.1) via `naga` (0 outil externe requis).
pub fn compile_warp_shader_spirv() -> Result<Vec<u32>> {
    let module = wgsl::parse_str(NV12_WARP_WGSL).map_err(|e| {
        anyhow!(
            "Erreur parsing WGSL shader warp : {}",
            e.emit_to_string(NV12_WARP_WGSL)
        )
    })?;
    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::PUSH_CONSTANT);
    let info = validator
        .validate(&module)
        .context("Échec validation Naga du shader compute NV12/Warp")?;
    let options = spv::Options {
        lang_version: (1, 3),
        flags: spv::WriterFlags::empty(),
        ..Default::default()
    };
    let words = spv::write_vec(&module, &info, &options, None)
        .context("Échec génération SPIR-V du shader compute NV12/Warp")?;
    Ok(words)
}

/// Pipeline Vulkan Compute autonome : conversion NV12/RGBA + dé-distorsion bilinéaire +
/// amélioration d'image (CAS/luminosité/contraste/gamma/horizon/SBS) vers une image `DEVICE_LOCAL`.
/// Possède 2 descriptor sets permanents (slots staging) + 2 descriptor sets dynamiques pour DMA-BUF (double-bufférisés).
pub struct VulkanWarpPipeline {
    pub descriptor_set_layout: vk::DescriptorSetLayout,
    pub pipeline_layout: vk::PipelineLayout,
    pub pipeline: vk::Pipeline,
    pub descriptor_pool: vk::DescriptorPool,
    pub descriptor_sets: [vk::DescriptorSet; 2],
    pub external_descriptor_sets: [vk::DescriptorSet; 2],
    pub output_image: vk::Image,
    pub output_memory: vk::DeviceMemory,
    pub output_view: vk::ImageView,
    pub width: u32,
    pub height: u32,
}

impl VulkanWarpPipeline {
    pub fn new(
        vk_instance: &ash::Instance,
        phys_device: vk::PhysicalDevice,
        vk_device: &ash::Device,
        staging_buffers: [vk::Buffer; 2],
        staging_size: u64,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let spirv = compile_warp_shader_spirv()?;

        let img_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);

        let output_image = unsafe { vk_device.create_image(&img_info, None)? };
        let mem_reqs = unsafe { vk_device.get_image_memory_requirements(output_image) };
        let mem_props = unsafe { vk_instance.get_physical_device_memory_properties(phys_device) };
        let mem_type = (0..mem_props.memory_type_count)
            .find(|&i| {
                (mem_reqs.memory_type_bits & (1 << i)) != 0
                    && mem_props.memory_types[i as usize]
                        .property_flags
                        .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            })
            .or_else(|| {
                (0..mem_props.memory_type_count)
                    .find(|&i| (mem_reqs.memory_type_bits & (1 << i)) != 0)
            })
            .ok_or_else(|| anyhow!("Aucune mémoire Vulkan disponible pour l'image warp GPU"))?;

        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let output_memory = unsafe {
            match vk_device.allocate_memory(&alloc, None) {
                Ok(m) => m,
                Err(e) => {
                    vk_device.destroy_image(output_image, None);
                    return Err(e.into());
                }
            }
        };
        if let Err(e) = unsafe { vk_device.bind_image_memory(output_image, output_memory, 0) } {
            unsafe {
                vk_device.destroy_image(output_image, None);
                vk_device.free_memory(output_memory, None);
            }
            return Err(e.into());
        }

        let view_info = vk::ImageViewCreateInfo::default()
            .image(output_image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        let output_view = unsafe {
            match vk_device.create_image_view(&view_info, None) {
                Ok(v) => v,
                Err(e) => {
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                    return Err(e.into());
                }
            }
        };

        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let ds_layout_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let descriptor_set_layout = match unsafe {
            vk_device.create_descriptor_set_layout(&ds_layout_info, None)
        } {
            Ok(l) => l,
            Err(e) => {
                unsafe {
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };

        let push_range = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: std::mem::size_of::<GpuWarpPushConstants>() as u32,
        }];
        let layouts = [descriptor_set_layout];
        let pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&push_range);
        let pipeline_layout = match unsafe { vk_device.create_pipeline_layout(&pl_info, None) } {
            Ok(l) => l,
            Err(e) => {
                unsafe {
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };

        let shader_info = vk::ShaderModuleCreateInfo::default().code(&spirv);
        let shader_module = match unsafe { vk_device.create_shader_module(&shader_info, None) } {
            Ok(m) => m,
            Err(e) => {
                unsafe {
                    vk_device.destroy_pipeline_layout(pipeline_layout, None);
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };
        let entry_name = match std::ffi::CString::new("main") {
            Ok(n) => n,
            Err(e) => {
                unsafe {
                    vk_device.destroy_shader_module(shader_module, None);
                    vk_device.destroy_pipeline_layout(pipeline_layout, None);
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };
        let stage_info = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader_module)
            .name(&entry_name);
        let cp_info = [vk::ComputePipelineCreateInfo::default()
            .stage(stage_info)
            .layout(pipeline_layout)];

        let pipeline_res = unsafe {
            vk_device.create_compute_pipelines(vk::PipelineCache::null(), &cp_info, None)
        };
        unsafe { vk_device.destroy_shader_module(shader_module, None) };
        let pipeline = match pipeline_res {
            Ok(mut pipes) => pipes.remove(0),
            Err((_, e)) => {
                unsafe {
                    vk_device.destroy_pipeline_layout(pipeline_layout, None);
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(anyhow!("Échec création ComputePipeline Vulkan warp : {}", e));
            }
        };

        let pool_sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 4,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: 4,
            },
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(4)
            .pool_sizes(&pool_sizes);
        let descriptor_pool = match unsafe { vk_device.create_descriptor_pool(&pool_info, None) } {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    vk_device.destroy_pipeline(pipeline, None);
                    vk_device.destroy_pipeline_layout(pipeline_layout, None);
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };

        let set_layouts = [
            descriptor_set_layout,
            descriptor_set_layout,
            descriptor_set_layout,
            descriptor_set_layout,
        ];
        let alloc_sets = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool)
            .set_layouts(&set_layouts);
        let sets_vec = match unsafe { vk_device.allocate_descriptor_sets(&alloc_sets) } {
            Ok(s) => s,
            Err(e) => {
                unsafe {
                    vk_device.destroy_descriptor_pool(descriptor_pool, None);
                    vk_device.destroy_pipeline(pipeline, None);
                    vk_device.destroy_pipeline_layout(pipeline_layout, None);
                    vk_device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    vk_device.destroy_image_view(output_view, None);
                    vk_device.destroy_image(output_image, None);
                    vk_device.free_memory(output_memory, None);
                }
                return Err(e.into());
            }
        };
        let descriptor_sets = [sets_vec[0], sets_vec[1]];
        let external_descriptor_sets = [sets_vec[2], sets_vec[3]];

        for (i, &ds) in descriptor_sets.iter().enumerate() {
            let buf_info = [vk::DescriptorBufferInfo {
                buffer: staging_buffers[i],
                offset: 0,
                range: staging_size,
            }];
            let img_desc = [vk::DescriptorImageInfo {
                sampler: vk::Sampler::null(),
                image_view: output_view,
                image_layout: vk::ImageLayout::GENERAL,
            }];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(ds)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&buf_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(ds)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&img_desc),
            ];
            unsafe { vk_device.update_descriptor_sets(&writes, &[]) };
        }

        // Initialise le binding image de sortie sur les 2 descriptor sets externes (DMA-BUF double-bufférisé)
        let ext_img_desc = [vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: output_view,
            image_layout: vk::ImageLayout::GENERAL,
        }];
        let ext_writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(external_descriptor_sets[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .image_info(&ext_img_desc),
            vk::WriteDescriptorSet::default()
                .dst_set(external_descriptor_sets[1])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                .image_info(&ext_img_desc),
        ];
        unsafe { vk_device.update_descriptor_sets(&ext_writes, &[]) };

        log::info!(
            "[VulkanWarp] Compute shader GPU initialisé ({}x{}, SPIR-V {} mots, CAS/Horizon/SBS/DMA-BUF prêts).",
            width,
            height,
            spirv.len()
        );

        Ok(Self {
            descriptor_set_layout,
            pipeline_layout,
            pipeline,
            descriptor_pool,
            descriptor_sets,
            external_descriptor_sets,
            output_image,
            output_memory,
            output_view,
            width,
            height,
        })
    }

    /// Lie un `VkBuffer` externe (import DMA-BUF) sur le descriptor set du slot `slot_idx` avant dispatch.
    ///
    /// # Safety
    /// Le buffer doit rester vivant jusqu'à complétion de la fence du command buffer de ce slot.
    pub unsafe fn bind_external_buffer(
        &self,
        vk_device: &ash::Device,
        slot_idx: usize,
        external_buffer: vk::Buffer,
        size: u64,
    ) {
        let buf_info = [vk::DescriptorBufferInfo {
            buffer: external_buffer,
            offset: 0,
            range: size,
        }];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(self.external_descriptor_sets[slot_idx % 2])
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&buf_info)];
        vk_device.update_descriptor_sets(&writes, &[]);
    }

    /// Enregistre la passe Compute (NV12/RGBA + Warp bilinéaire + Enhance) sur le slot staging `slot_idx`.
    ///
    /// # Safety
    /// `cmd` doit être en état recording et `target_image` doit être une image Swapchain valide de taille `width x height`.
    pub unsafe fn record_warp_and_copy(
        &self,
        vk_device: &ash::Device,
        cmd: vk::CommandBuffer,
        slot_idx: usize,
        target_image: vk::Image,
        push: &GpuWarpPushConstants,
    ) {
        self.record_warp_and_copy_with_ds(
            vk_device,
            cmd,
            self.descriptor_sets[slot_idx % 2],
            target_image,
            push,
        );
    }

    /// Enregistre la passe Compute à partir d'un descriptor set externe (ex. DMA-BUF zéro-copie) pour `slot_idx`.
    ///
    /// # Safety
    /// `cmd` doit être en état recording et `external_descriptor_sets[slot_idx % 2]` doit pointer vers un buffer valide.
    pub unsafe fn record_warp_and_copy_external(
        &self,
        vk_device: &ash::Device,
        cmd: vk::CommandBuffer,
        slot_idx: usize,
        target_image: vk::Image,
        push: &GpuWarpPushConstants,
    ) {
        self.record_warp_and_copy_with_ds(
            vk_device,
            cmd,
            self.external_descriptor_sets[slot_idx % 2],
            target_image,
            push,
        );
    }

    unsafe fn record_warp_and_copy_with_ds(
        &self,
        vk_device: &ash::Device,
        cmd: vk::CommandBuffer,
        descriptor_set: vk::DescriptorSet,
        target_image: vk::Image,
        push: &GpuWarpPushConstants,
    ) {
        let subresource = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };

        // 1. Transition output_image -> GENERAL (pour écriture Compute Storage)
        // Barrière TRANSFER -> COMPUTE_SHADER pour sérialiser avec le cmd_copy_image (TRANSFER_READ)
        // d'une frame précédente encore en vol sur la même file (évite le hazard Write-After-Read).
        let barrier_out_general = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .dst_access_mask(vk::AccessFlags::SHADER_WRITE)
            .image(self.output_image)
            .subresource_range(subresource);

        vk_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier_out_general],
        );

        // 2. Exécution Compute Shader (groupes 16x16)
        vk_device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
        vk_device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            self.pipeline_layout,
            0,
            &[descriptor_set],
            &[],
        );
        vk_device.cmd_push_constants(
            cmd,
            self.pipeline_layout,
            vk::ShaderStageFlags::COMPUTE,
            0,
            push.as_bytes(),
        );
        vk_device.cmd_dispatch(cmd, self.width.div_ceil(16), self.height.div_ceil(16), 1);

        // 3. Barrières : output_image -> TRANSFER_SRC_OPTIMAL, target_image -> TRANSFER_DST_OPTIMAL
        let barriers_copy = [
            vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .image(self.output_image)
                .subresource_range(subresource),
            vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .image(target_image)
                .subresource_range(subresource),
        ];
        vk_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &barriers_copy,
        );

        // 4. Copie GPU -> GPU vers l'image Swapchain OpenXR
        let region = vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            src_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            extent: vk::Extent3D {
                width: self.width,
                height: self.height,
                depth: 1,
            },
        };
        vk_device.cmd_copy_image(
            cmd,
            self.output_image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            target_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
        );

        // 5. Transition target_image -> COLOR_ATTACHMENT_OPTIMAL pour le compositeur OpenXR
        let barrier_present = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ)
            .image(target_image)
            .subresource_range(subresource);
        vk_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier_present],
        );
    }

    pub unsafe fn destroy(&self, vk_device: &ash::Device) {
        vk_device.destroy_descriptor_pool(self.descriptor_pool, None);
        vk_device.destroy_pipeline(self.pipeline, None);
        vk_device.destroy_pipeline_layout(self.pipeline_layout, None);
        vk_device.destroy_descriptor_set_layout(self.descriptor_set_layout, None);
        vk_device.destroy_image_view(self.output_view, None);
        vk_device.destroy_image(self.output_image, None);
        vk_device.free_memory(self.output_memory, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compile_nv12_warp_wgsl_to_spirv() {
        let words = compile_warp_shader_spirv().expect("Compilation WGSL -> SPIR-V échouée");
        assert!(words.len() > 64, "SPIR-V trop court");
        // Magic SPIR-V = 0x07230203
        assert_eq!(words[0], 0x0723_0203);
    }

    #[test]
    fn test_push_constants_flags_and_layout() {
        let enhance = GpuImageEnhanceParams {
            brightness: 0.1,
            contrast: 1.2,
            gamma: 0.9,
            sharpness: 0.5,
            horizon_roll_rad: 0.15,
            stereo_sbs: true,
        };
        let pc = GpuWarpPushConstants::new(1280, 720, true, true, -0.14, 0.03, 140.0, enhance);
        assert_eq!(pc.format_flags, 0b1_1111);
        assert_eq!(pc.as_bytes().len(), 64);
        // En mode Stereo SBS, l'aspect par œil vaut (1280/2)/720
        assert!((pc.aspect - (640.0 / 720.0)).abs() < 0.001);
    }
}
