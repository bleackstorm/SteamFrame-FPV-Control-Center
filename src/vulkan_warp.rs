use anyhow::{anyhow, Context, Result};
use ash::vk;
use naga::back::spv;
use naga::front::wgsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};

/// Paramètres uniformes poussés au compute shader Vulkan via push constants (32 octets).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuWarpPushConstants {
    pub width: u32,
    pub height: u32,
    /// Bit 0 : 1 = NV12, 0 = RGBA ; Bit 1 : 1 = swap R/B (BGRA) ; Bit 2 : 1 = warp optique actif
    pub format_flags: u32,
    pub _pad: u32,
    pub k1: f32,
    pub k2: f32,
    pub fov_scale: f32,
    pub aspect: f32,
}

impl GpuWarpPushConstants {
    pub fn new(
        width: u32,
        height: u32,
        is_nv12: bool,
        swap_rb: bool,
        k1: f32,
        k2: f32,
        fov_deg: f32,
    ) -> Self {
        let warp_enabled = k1.abs() > 1e-4 || k2.abs() > 1e-4;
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
        let aspect = if height > 0 {
            width as f32 / height as f32
        } else {
            16.0 / 9.0
        };
        let fov_scale = (fov_deg.clamp(60.0, 180.0) / 140.0).clamp(0.75, 1.15);
        Self {
            width,
            height,
            format_flags: flags,
            _pad: 0,
            k1,
            k2,
            fov_scale,
            aspect,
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

/// Shader WGSL de conversion NV12/RGBA -> RGBA/BGRA avec dé-distorsion optique bilinéaire sur GPU.
const NV12_WARP_WGSL: &str = r#"
struct WarpParams {
    width: u32,
    height: u32,
    format_flags: u32,
    _pad: u32,
    k1: f32,
    k2: f32,
    fov_scale: f32,
    aspect: f32,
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
    let idx = y * params.width + x;
    let w = src_words[idx];
    let r = f32(w & 0xFFu) / 255.0;
    let g = f32((w >> 8u) & 0xFFu) / 255.0;
    let b = f32((w >> 16u) & 0xFFu) / 255.0;
    let a = f32((w >> 24u) & 0xFFu) / 255.0;
    return vec4<f32>(r, g, b, a);
}

fn fetch_nv12(x: u32, y: u32) -> vec4<f32> {
    let y_idx = y * params.width + x;
    let y_val = read_byte(y_idx);
    let uv_base = params.width * params.height + (y >> 1u) * params.width + ((x >> 1u) << 1u);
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

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.width || gid.y >= params.height) {
        return;
    }

    let is_nv12 = (params.format_flags & 1u) != 0u;
    let swap_rb = (params.format_flags & 2u) != 0u;
    let warp_on = (params.format_flags & 4u) != 0u;

    var color: vec4<f32>;

    if (!warp_on) {
        color = sample_pixel(gid.x, gid.y, is_nv12);
    } else {
        let fw = f32(params.width);
        let fh = f32(params.height);
        let nx = ((f32(gid.x) + 0.5) / fw) * 2.0 - 1.0;
        let ny = ((f32(gid.y) + 0.5) / fh) * 2.0 - 1.0;

        let max_a = max(params.aspect, 1.0);
        let rx = nx * (params.aspect / max_a);
        let ry = ny / max_a;
        let r2 = min(rx * rx + ry * ry, 1.5);
        let r4 = r2 * r2;

        let poly = clamp(1.0 + params.k1 * r2 + params.k2 * r4, 0.25, 2.5);
        let factor = poly / params.fov_scale;

        let src_u = clamp((nx * factor + 1.0) * 0.5, 0.0, 1.0) * (fw - 1.0);
        let src_v = clamp((ny * factor + 1.0) * 0.5, 0.0, 1.0) * (fh - 1.0);

        let x0 = u32(floor(src_u));
        let y0 = u32(floor(src_v));
        let x1 = min(x0 + 1u, params.width - 1u);
        let y1 = min(y0 + 1u, params.height - 1u);
        let fx = src_u - f32(x0);
        let fy = src_v - f32(y0);

        let c00 = sample_pixel(x0, y0, is_nv12);
        let c10 = sample_pixel(x1, y0, is_nv12);
        let c01 = sample_pixel(x0, y1, is_nv12);
        let c11 = sample_pixel(x1, y1, is_nv12);

        let top = mix(c00, c10, fx);
        let bot = mix(c01, c11, fx);
        color = mix(top, bot, fy);
    }

    if (swap_rb) {
        color = vec4<f32>(color.b, color.g, color.r, color.a);
    }

    textureStore(dst_img, vec2<i32>(i32(gid.x), i32(gid.y)), color);
}
"#;

/// Compile le shader WGSL en mots SPIR-V (Vulkan 1.1) via `naga` (0 outil externe requis).
pub fn compile_warp_shader_spirv() -> Result<Vec<u32>> {
    let module = wgsl::parse_str(NV12_WARP_WGSL)
        .map_err(|e| anyhow!("Erreur parsing WGSL shader warp : {}", e.emit_to_string(NV12_WARP_WGSL)))?;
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

/// Pipeline Vulkan Compute autonome : conversion NV12/RGBA + dé-distorsion bilinéaire vers une image `DEVICE_LOCAL`.
pub struct VulkanWarpPipeline {
    pub descriptor_set_layout: vk::DescriptorSetLayout,
    pub pipeline_layout: vk::PipelineLayout,
    pub pipeline: vk::Pipeline,
    pub descriptor_pool: vk::DescriptorPool,
    pub descriptor_sets: [vk::DescriptorSet; 2],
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
        let descriptor_set_layout =
            unsafe { vk_device.create_descriptor_set_layout(&ds_layout_info, None)? };

        let push_range = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: std::mem::size_of::<GpuWarpPushConstants>() as u32,
        }];
        let layouts = [descriptor_set_layout];
        let pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&push_range);
        let pipeline_layout = unsafe { vk_device.create_pipeline_layout(&pl_info, None)? };

        let shader_info = vk::ShaderModuleCreateInfo::default().code(&spirv);
        let shader_module = unsafe { vk_device.create_shader_module(&shader_info, None)? };
        let entry_name = std::ffi::CString::new("main")?;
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
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: 2,
            },
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(2)
            .pool_sizes(&pool_sizes);
        let descriptor_pool = unsafe { vk_device.create_descriptor_pool(&pool_info, None)? };

        let set_layouts = [descriptor_set_layout, descriptor_set_layout];
        let alloc_sets = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool)
            .set_layouts(&set_layouts);
        let sets_vec = unsafe { vk_device.allocate_descriptor_sets(&alloc_sets)? };
        let descriptor_sets = [sets_vec[0], sets_vec[1]];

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

        log::info!(
            "[VulkanWarp] Compute shader GPU initialisé ({}x{}, SPIR-V {} mots).",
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
            output_image,
            output_memory,
            output_view,
            width,
            height,
        })
    }

    /// Enregistre la passe Compute (NV12/RGBA + Warp bilinéaire) puis la copie GPU vers `target_image`.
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
        let subresource = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };

        // 1. Transition output_image -> GENERAL (pour écriture Compute Storage)
        let barrier_out_general = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_access_mask(vk::AccessFlags::empty())
            .dst_access_mask(vk::AccessFlags::SHADER_WRITE)
            .image(self.output_image)
            .subresource_range(subresource);

        vk_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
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
            &[self.descriptor_sets[slot_idx % 2]],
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
    fn test_push_constants_flags() {
        let pc = GpuWarpPushConstants::new(1280, 720, true, true, -0.14, 0.03, 140.0);
        assert_eq!(pc.format_flags, 0b111);
        assert_eq!(pc.as_bytes().len(), 32);
    }
}
