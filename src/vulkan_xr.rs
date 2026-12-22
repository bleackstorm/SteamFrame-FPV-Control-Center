use crate::video_usb::DmaBufFrame;
use crate::vulkan_warp::{GpuImageEnhanceParams, GpuWarpPushConstants, VulkanWarpPipeline};
use anyhow::{anyhow, Context, Result};
use ash::vk::{self, Handle};
use openxr as xr;
use std::ffi::{CStr, CString};
use std::os::fd::{AsRawFd, IntoRawFd};

/// Timeout maximal d'attente d'une fence Vulkan (2 s) afin qu'un `VK_ERROR_DEVICE_LOST`
/// remonte proprement au lieu de bloquer le thread de rendu VR indéfiniment.
const FENCE_WAIT_TIMEOUT_NS: u64 = 2_000_000_000;

/// Guard RAII pour garantir la libération d'un buffer/mémoire DMA-BUF importé
/// si une erreur survient avant le transfert de propriété vers `pending_dmabuf_cleanup`.
struct DmaBufImportGuard<'a> {
    device: &'a ash::Device,
    buf: vk::Buffer,
    mem: vk::DeviceMemory,
    armed: bool,
}

impl<'a> DmaBufImportGuard<'a> {
    fn new(device: &'a ash::Device, buf: vk::Buffer, mem: vk::DeviceMemory) -> Self {
        Self {
            device,
            buf,
            mem,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DmaBufImportGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                self.device.free_memory(self.mem, None);
                self.device.destroy_buffer(self.buf, None);
            }
        }
    }
}

/// Un slot de staging double-bufférisé : tampon HOST_VISIBLE + command buffer + fence dédiée.
/// La fence est créée SIGNALED et attendue au DÉBUT de la frame N+2, permettant un recouvrement CPU/GPU complet.
pub struct StagingSlot {
    pub command_buffer: vk::CommandBuffer,
    pub fence: vk::Fence,
    /// `true` lorsque la fence est signalée ou qu'un `queue_submit` est en cours dessus.
    /// Passe à `false` entre `reset_fences` et `queue_submit` réussi pour éviter un deadlock si `queue_submit` échoue.
    pub fence_waitable: bool,
    pub buffer: vk::Buffer,
    pub memory: vk::DeviceMemory,
    pub mapped_ptr: *mut u8,
    pub size: usize,
}

impl StagingSlot {
    unsafe fn create(
        vk_instance: &ash::Instance,
        phys_device: vk::PhysicalDevice,
        vk_device: &ash::Device,
        command_pool: vk::CommandPool,
        size: usize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self> {
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let command_buffer = vk_device.allocate_command_buffers(&alloc_info)?[0];

        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        let fence = vk_device.create_fence(&fence_info, None)?;

        let buffer_info = vk::BufferCreateInfo::default()
            .size(size as u64)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = match vk_device.create_buffer(&buffer_info, None) {
            Ok(b) => b,
            Err(e) => {
                vk_device.destroy_fence(fence, None);
                return Err(e.into());
            }
        };

        let mem_reqs = vk_device.get_buffer_memory_requirements(buffer);
        let mem_props = vk_instance.get_physical_device_memory_properties(phys_device);
        let Some(memory_type_index) = (0..mem_props.memory_type_count).find(|&i| {
            let suitable = (mem_reqs.memory_type_bits & (1 << i)) != 0;
            let flags = mem_props.memory_types[i as usize].property_flags;
            suitable
                && flags.contains(
                    vk::MemoryPropertyFlags::HOST_VISIBLE
                        | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
        }) else {
            vk_device.destroy_buffer(buffer, None);
            vk_device.destroy_fence(fence, None);
            return Err(anyhow!(
                "Aucune mémoire Vulkan HOST_VISIBLE | HOST_COHERENT trouvée"
            ));
        };

        let mem_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(memory_type_index);
        let memory = match vk_device.allocate_memory(&mem_alloc, None) {
            Ok(m) => m,
            Err(e) => {
                vk_device.destroy_buffer(buffer, None);
                vk_device.destroy_fence(fence, None);
                return Err(e.into());
            }
        };

        if let Err(e) = vk_device.bind_buffer_memory(buffer, memory, 0) {
            vk_device.free_memory(memory, None);
            vk_device.destroy_buffer(buffer, None);
            vk_device.destroy_fence(fence, None);
            return Err(e.into());
        }

        let mapped_ptr = match vk_device.map_memory(memory, 0, size as u64, vk::MemoryMapFlags::empty()) {
            Ok(ptr) => ptr as *mut u8,
            Err(e) => {
                vk_device.free_memory(memory, None);
                vk_device.destroy_buffer(buffer, None);
                vk_device.destroy_fence(fence, None);
                return Err(e.into());
            }
        };

        Ok(Self {
            command_buffer,
            fence,
            fence_waitable: true,
            buffer,
            memory,
            mapped_ptr,
            size,
        })
    }

    unsafe fn destroy(&mut self, vk_device: &ash::Device) {
        if !self.mapped_ptr.is_null() {
            vk_device.unmap_memory(self.memory);
            self.mapped_ptr = std::ptr::null_mut();
        }
        vk_device.destroy_buffer(self.buffer, None);
        vk_device.free_memory(self.memory, None);
        vk_device.destroy_fence(self.fence, None);
    }
}

pub const PASSTHROUGH_SWAPCHAIN_SIZE: u32 = 64;

/// Moteur de rendu OpenXR + Vulkan à double couche :
/// - Couche 0 (Vidéo) : Swapchain vidéo + Compute Shader GPU (NV12/RGBA + Warp optique bilinéaire) + double-buffering fences.
/// - Couche 1 (OSD / Menu VR) : Swapchain transparent dédié (`CompositionLayerQuad`), mis à jour uniquement quand dirty (10–20 Hz).
/// - Couche Passthrough : Swapchain transparent `64x64` (`RGBA(0,0,0,0)`) pour `CompositionLayerProjection` en mode `ALPHA_BLEND`.
#[allow(dead_code)]
pub struct VulkanXrContext {
    pub vk_entry: ash::Entry,
    pub vk_instance: ash::Instance,
    pub phys_device: vk::PhysicalDevice,
    pub vk_device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family_index: u32,
    pub command_pool: vk::CommandPool,
    pub video_slots: [StagingSlot; 2],
    pub video_slot_cursor: usize,
    pub pending_dmabuf_cleanup: [Option<(vk::Buffer, vk::DeviceMemory)>; 2],
    pub supports_dmabuf: bool,
    pub osd_slots: [StagingSlot; 2],
    pub osd_slot_cursor: usize,
    pub warp_pipeline: Option<VulkanWarpPipeline>,
    pub swap_rb: bool,
    pub swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    pub swapchain_images: Vec<vk::Image>,
    pub osd_swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    pub osd_swapchain_images: Vec<vk::Image>,
    pub passthrough_swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    pub passthrough_swapchain_images: Vec<vk::Image>,
    pub has_uploaded_video: bool,
    pub has_uploaded_osd: bool,
    pub has_cleared_passthrough: bool,
    pub frame_stream: Option<xr::FrameStream<xr::Vulkan>>,
    pub frame_wait: Option<xr::FrameWaiter>,
    pub session: Option<xr::Session<xr::Vulkan>>,
    pub width: u32,
    pub height: u32,
    pub osd_width: u32,
    pub osd_height: u32,
}

/// Garde RAII empêchant toute fuite de ressources Vulkan/OpenXR si `VulkanXrContext::new` échoue en cours d'initialisation.
#[derive(Default)]
struct PartialVulkanInit {
    vk_instance: Option<ash::Instance>,
    vk_device: Option<ash::Device>,
    command_pool: Option<vk::CommandPool>,
    video_slots: Vec<StagingSlot>,
    osd_slots: Vec<StagingSlot>,
    warp_pipeline: Option<VulkanWarpPipeline>,
    swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    osd_swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    passthrough_swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    frame_stream: Option<xr::FrameStream<xr::Vulkan>>,
    frame_wait: Option<xr::FrameWaiter>,
    session: Option<xr::Session<xr::Vulkan>>,
}

impl Drop for PartialVulkanInit {
    fn drop(&mut self) {
        unsafe {
            if let Some(ref dev) = self.vk_device {
                let _ = dev.device_wait_idle();
            }
            drop(self.passthrough_swapchain.take());
            drop(self.osd_swapchain.take());
            drop(self.swapchain.take());
            drop(self.frame_stream.take());
            drop(self.frame_wait.take());
            drop(self.session.take());
            if let Some(ref dev) = self.vk_device {
                let _ = dev.device_wait_idle();
                if let Some(wp) = self.warp_pipeline.take() {
                    wp.destroy(dev);
                }
                for slot in &mut self.video_slots {
                    slot.destroy(dev);
                }
                for slot in &mut self.osd_slots {
                    slot.destroy(dev);
                }
                if let Some(pool) = self.command_pool.take() {
                    dev.destroy_command_pool(pool, None);
                }
                dev.destroy_device(None);
            }
            if let Some(ref inst) = self.vk_instance {
                inst.destroy_instance(None);
            }
        }
    }
}

// SAFETY: VulkanXrContext ne partage aucun accès mutable concurrent (pas de `Sync`) ;
// le transfert entre threads est sûr tant que le contexte est utilisé exclusivement
// depuis le thread de rendu OpenXR propriétaire via `&mut self`.
unsafe impl Send for VulkanXrContext {}

impl VulkanXrContext {
    pub fn new(
        xr_instance: &xr::Instance,
        system: xr::SystemId,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(anyhow!(
                "Dimensions Swapchain invalides : {}x{}",
                width,
                height
            ));
        }
        let staging_size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| anyhow!("Overflow taille staging Vulkan {}x{}", width, height))?;

        let reqs = xr_instance
            .graphics_requirements::<xr::Vulkan>(system)
            .context("Impossible de récupérer les prérequis Vulkan OpenXR")?;

        let min_v = reqs.min_api_version_supported;
        let requested_major = min_v.major().max(1);
        let requested_minor = if min_v.major() > 1 {
            min_v.minor()
        } else {
            min_v.minor().max(1)
        };
        let target_vk_version =
            vk::make_api_version(0, requested_major as u32, requested_minor as u32, 0);

        let vk_entry = unsafe { ash::Entry::load().context("Impossible de charger libvulkan.so")? };
        let app_name = CString::new("SphereFrameFPV")?;
        let engine_name = CString::new("SphereFrameVulkan")?;

        let app_info = vk::ApplicationInfo::default()
            .application_name(&app_name)
            .application_version(1)
            .engine_name(&engine_name)
            .engine_version(1)
            .api_version(target_vk_version);

        let vk_instance_create_info = vk::InstanceCreateInfo::default().application_info(&app_info);

        let mut init = PartialVulkanInit::default();

        #[allow(clippy::missing_transmute_annotations)]
        let vk_instance_raw = unsafe {
            xr_instance
                .create_vulkan_instance(
                    system,
                    // SAFETY: vkGetInstanceProcAddr d'ash a exactement l'ABI C PFN_vkGetInstanceProcAddr attendue par openxr.
                    std::mem::transmute::<vk::PFN_vkGetInstanceProcAddr, _>(
                        vk_entry.static_fn().get_instance_proc_addr,
                    ),
                    &vk_instance_create_info as *const _ as *const _,
                )
                .context("Échec de xrCreateVulkanInstanceKHR")?
                .map_err(vk::Result::from_raw)
                .context("Erreur Vulkan lors de la création de VkInstance")?
        };

        init.vk_instance = Some(unsafe {
            ash::Instance::load(
                vk_entry.static_fn(),
                vk::Instance::from_raw(vk_instance_raw as u64),
            )
        });
        let vk_instance_ref = init.vk_instance.as_ref().unwrap();

        let phys_device_raw = unsafe {
            xr_instance
                .vulkan_graphics_device(system, vk_instance_ref.handle().as_raw() as _)
                .context("Impossible d'obtenir le VkPhysicalDevice pour le Steam Frame")?
        };
        let phys_device = vk::PhysicalDevice::from_raw(phys_device_raw as u64);

        let queue_props =
            unsafe { vk_instance_ref.get_physical_device_queue_family_properties(phys_device) };
        // Préférer une file GRAPHICS + COMPUTE (toutes les files GRAPHICS modernes supportent aussi COMPUTE & TRANSFER).
        let queue_family_index = queue_props
            .iter()
            .enumerate()
            .find_map(|(idx, info)| {
                if info
                    .queue_flags
                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
                {
                    Some(idx as u32)
                } else {
                    None
                }
            })
            .or_else(|| {
                queue_props.iter().enumerate().find_map(|(idx, info)| {
                    if info.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
                        Some(idx as u32)
                    } else {
                        None
                    }
                })
            })
            .ok_or_else(|| anyhow!("Aucune file Vulkan GRAPHICS trouvée"))?;
        let supports_compute = queue_props[queue_family_index as usize]
            .queue_flags
            .contains(vk::QueueFlags::COMPUTE);

        let queue_priorities = [1.0f32];
        let queue_create_info = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&queue_priorities)];

        // Sonde des extensions DMA-BUF (zéro-copie GStreamer -> Vulkan)
        let dev_exts = unsafe {
            vk_instance_ref
                .enumerate_device_extension_properties(phys_device)
                .unwrap_or_default()
        };
        let has_ext = |target: &CStr| {
            dev_exts.iter().any(|p| {
                let name = unsafe { CStr::from_ptr(p.extension_name.as_ptr()) };
                name == target
            })
        };
        let ext_fd = vk::KHR_EXTERNAL_MEMORY_FD_NAME;
        let ext_dmabuf = vk::EXT_EXTERNAL_MEMORY_DMA_BUF_NAME;
        let supports_dmabuf = has_ext(ext_fd) && has_ext(ext_dmabuf);
        let enabled_dev_exts: Vec<*const std::ffi::c_char> = if supports_dmabuf {
            vec![ext_fd.as_ptr(), ext_dmabuf.as_ptr()]
        } else {
            Vec::new()
        };

        let device_create_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_create_info)
            .enabled_extension_names(&enabled_dev_exts);

        #[allow(clippy::missing_transmute_annotations)]
        let vk_device_raw = unsafe {
            xr_instance
                .create_vulkan_device(
                    system,
                    // SAFETY: vkGetInstanceProcAddr d'ash a exactement l'ABI C PFN_vkGetInstanceProcAddr attendue par openxr.
                    std::mem::transmute::<vk::PFN_vkGetInstanceProcAddr, _>(
                        vk_entry.static_fn().get_instance_proc_addr,
                    ),
                    phys_device.as_raw() as _,
                    &device_create_info as *const _ as *const _,
                )
                .context("Échec de xrCreateVulkanDeviceKHR")?
                .map_err(vk::Result::from_raw)
                .context("Erreur Vulkan lors de la création de VkDevice")?
        };

        init.vk_device = Some(unsafe {
            ash::Device::load(
                vk_instance_ref.fp_v1_0(),
                vk::Device::from_raw(vk_device_raw as u64),
            )
        });
        let vk_device_ref = init.vk_device.as_ref().unwrap();
        let queue = unsafe { vk_device_ref.get_device_queue(queue_family_index, 0) };

        let (session, frame_wait, frame_stream) = unsafe {
            xr_instance
                .create_session::<xr::Vulkan>(
                    system,
                    &xr::vulkan::SessionCreateInfo {
                        instance: vk_instance_ref.handle().as_raw() as _,
                        physical_device: phys_device.as_raw() as _,
                        device: vk_device_ref.handle().as_raw() as _,
                        queue_family_index,
                        queue_index: 0,
                    },
                )
                .context("Impossible de créer la session OpenXR Vulkan")?
        };
        init.session = Some(session);
        init.frame_wait = Some(frame_wait);
        init.frame_stream = Some(frame_stream);

        let formats = init.session.as_ref().unwrap().enumerate_swapchain_formats()?;
        let (format, swap_rb) = if formats.contains(&(vk::Format::R8G8B8A8_SRGB.as_raw() as u32)) {
            (vk::Format::R8G8B8A8_SRGB.as_raw() as u32, false)
        } else if formats.contains(&(vk::Format::R8G8B8A8_UNORM.as_raw() as u32)) {
            (vk::Format::R8G8B8A8_UNORM.as_raw() as u32, false)
        } else if formats.contains(&(vk::Format::B8G8R8A8_SRGB.as_raw() as u32)) {
            (vk::Format::B8G8R8A8_SRGB.as_raw() as u32, true)
        } else if formats.contains(&(vk::Format::B8G8R8A8_UNORM.as_raw() as u32)) {
            (vk::Format::B8G8R8A8_UNORM.as_raw() as u32, true)
        } else {
            return Err(anyhow!(
                "Aucun format Swapchain 8-bit RGBA/BGRA supporté par le runtime OpenXR ({:?})",
                formats
            ));
        };

        let sc_info = xr::SwapchainCreateInfo {
            create_flags: xr::SwapchainCreateFlags::EMPTY,
            usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                | xr::SwapchainUsageFlags::SAMPLED
                | xr::SwapchainUsageFlags::TRANSFER_DST,
            format,
            sample_count: 1,
            width,
            height,
            face_count: 1,
            array_size: 1,
            mip_count: 1,
        };

        let swapchain = init.session.as_ref().unwrap().create_swapchain(&sc_info)?;
        let swapchain_images: Vec<vk::Image> = swapchain
            .enumerate_images()?
            .into_iter()
            .map(vk::Image::from_raw)
            .collect();
        init.swapchain = Some(swapchain);

        // Seconde Swapchain dédiée à l'OSD et au Menu VR (supersamplée >= 1080p pour des polices ultra-nettes)
        let (osd_width, osd_height) = if height < 1080 {
            let target_h = 1080u32;
            let target_w = ((width as u64 * target_h as u64) / height.max(1) as u64) as u32;
            ((target_w + 3) & !3, target_h)
        } else {
            (width, height)
        };
        let osd_sc_info = xr::SwapchainCreateInfo {
            width: osd_width,
            height: osd_height,
            ..sc_info
        };
        let (osd_swapchain, osd_swapchain_images) =
            match init.session.as_ref().unwrap().create_swapchain(&osd_sc_info) {
                Ok(osd_sc) => match osd_sc.enumerate_images() {
                    Ok(imgs) => {
                        let vk_imgs: Vec<vk::Image> =
                            imgs.into_iter().map(vk::Image::from_raw).collect();
                        log::info!(
                            "[VulkanXrContext] Couche OpenXR OSD/Menu dédiée initialisée ({}x{}).",
                            osd_width,
                            osd_height
                        );
                        (Some(osd_sc), vk_imgs)
                    }
                    Err(e) => {
                        log::warn!("[VulkanXrContext] Impossible d'énumérer osd_swapchain : {}", e);
                        (None, Vec::new())
                    }
                },
                Err(e) => {
                    log::warn!(
                        "[VulkanXrContext] Swapchain OSD dédiée indisponible ({}), repli CPU.",
                        e
                    );
                    (None, Vec::new())
                }
            };
        init.osd_swapchain = osd_swapchain;

        // Swapchain minimal transparent (64x64) pour CompositionLayerProjection en mode Passthrough ALPHA_BLEND
        // (SteamVR exige une couche Projection transparente pour activer CTrackedCamera en ALPHA_BLEND)
        let pt_sc_info = xr::SwapchainCreateInfo {
            width: PASSTHROUGH_SWAPCHAIN_SIZE,
            height: PASSTHROUGH_SWAPCHAIN_SIZE,
            ..sc_info
        };
        let (passthrough_swapchain, passthrough_swapchain_images) =
            match init.session.as_ref().unwrap().create_swapchain(&pt_sc_info) {
                Ok(pt_sc) => match pt_sc.enumerate_images() {
                    Ok(imgs) => (
                        Some(pt_sc),
                        imgs.into_iter().map(vk::Image::from_raw).collect(),
                    ),
                    Err(e) => {
                        log::warn!(
                            "[VulkanXrContext] Impossible d'énumérer passthrough_swapchain : {}",
                            e
                        );
                        (None, Vec::new())
                    }
                },
                Err(e) => {
                    log::warn!(
                        "[VulkanXrContext] Swapchain passthrough indisponible : {}",
                        e
                    );
                    (None, Vec::new())
                }
            };
        init.passthrough_swapchain = passthrough_swapchain;

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue_family_index)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { vk_device_ref.create_command_pool(&pool_info, None)? };
        init.command_pool = Some(command_pool);

        // 2 slots vidéo (TRANSFER_SRC | STORAGE_BUFFER pour le Compute Shader NV12/Warp)
        for _ in 0..2 {
            let slot = unsafe {
                StagingSlot::create(
                    vk_instance_ref,
                    phys_device,
                    vk_device_ref,
                    command_pool,
                    staging_size,
                    vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::STORAGE_BUFFER,
                )?
            };
            init.video_slots.push(slot);
        }

        // 2 slots OSD/Menu (TRANSFER_SRC, dimensionnés à osd_width × osd_height)
        let osd_staging_size = (osd_width as usize)
            .checked_mul(osd_height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| anyhow!("Débordement taille tampon staging OSD"))?;
        for _ in 0..2 {
            let slot = unsafe {
                StagingSlot::create(
                    vk_instance_ref,
                    phys_device,
                    vk_device_ref,
                    command_pool,
                    osd_staging_size,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                )?
            };
            init.osd_slots.push(slot);
        }

        // Pipeline Compute Shader GPU (NV12/RGBA + Warp optique bilinéaire)
        if supports_compute {
            let bufs = [init.video_slots[0].buffer, init.video_slots[1].buffer];
            match VulkanWarpPipeline::new(
                vk_instance_ref,
                phys_device,
                vk_device_ref,
                bufs,
                staging_size as u64,
                width,
                height,
            ) {
                Ok(wp) => {
                    init.warp_pipeline = Some(wp);
                }
                Err(e) => {
                    log::warn!(
                        "[VulkanXrContext] Compute shader GPU warp indisponible ({}), repli copie directe.",
                        e
                    );
                }
            }
        }

        let mut v_iter = init.video_slots.drain(..);
        let video_slots = [v_iter.next().unwrap(), v_iter.next().unwrap()];
        let mut o_iter = init.osd_slots.drain(..);
        let osd_slots = [o_iter.next().unwrap(), o_iter.next().unwrap()];

        log::info!(
            "[VulkanXrContext] Session OpenXR Vulkan prête ({}x{}, swap_rb={}, gpu_warp={}, dmabuf={}, osd_layer={}).",
            width,
            height,
            swap_rb,
            init.warp_pipeline.is_some(),
            supports_dmabuf,
            init.osd_swapchain.is_some()
        );

        Ok(Self {
            vk_entry,
            vk_instance: init.vk_instance.take().unwrap(),
            phys_device,
            vk_device: init.vk_device.take().unwrap(),
            queue,
            queue_family_index,
            command_pool: init.command_pool.take().unwrap(),
            video_slots,
            video_slot_cursor: 0,
            pending_dmabuf_cleanup: [None, None],
            supports_dmabuf,
            osd_slots,
            osd_slot_cursor: 0,
            warp_pipeline: init.warp_pipeline.take(),
            swap_rb,
            session: init.session.take(),
            frame_wait: init.frame_wait.take(),
            frame_stream: init.frame_stream.take(),
            swapchain: init.swapchain.take(),
            swapchain_images,
            osd_swapchain: init.osd_swapchain.take(),
            osd_swapchain_images,
            passthrough_swapchain: init.passthrough_swapchain.take(),
            passthrough_swapchain_images,
            has_uploaded_video: false,
            has_uploaded_osd: false,
            has_cleared_passthrough: false,
            width,
            height,
            osd_width,
            osd_height,
        })
    }

    pub fn has_gpu_warp(&self) -> bool {
        self.warp_pipeline.is_some()
    }

    pub fn supports_dmabuf(&self) -> bool {
        self.supports_dmabuf && self.warp_pipeline.is_some()
    }

    pub fn has_osd_layer(&self) -> bool {
        self.osd_swapchain.is_some() && !self.osd_swapchain_images.is_empty()
    }

    /// Importe un descripteur DMA-BUF linéaire GStreamer directement en `VkBuffer` GPU (0 copie CPU)
    /// et exécute le Compute Shader (NV12 + warp optique + amélioration image + copie swapchain).
    pub fn upload_video_dmabuf(
        &mut self,
        dmabuf: &DmaBufFrame,
        k1: f32,
        k2: f32,
        fov_deg: f32,
        enhance: GpuImageEnhanceParams,
    ) -> Result<()> {
        if !self.supports_dmabuf() {
            return Err(anyhow!("Import DMA-BUF Vulkan indisponible sur ce GPU"));
        }
        if dmabuf.width != self.width || dmabuf.height != self.height {
            return Err(anyhow!(
                "Dimensions DMA-BUF ({}x{}) incompatibles avec la swapchain ({}x{})",
                dmabuf.width,
                dmabuf.height,
                self.width,
                self.height
            ));
        }
        let dup_fd = dmabuf
            .fd
            .try_clone()
            .context("Échec dup() du descripteur DMA-BUF")?;

        let swapchain = self
            .swapchain
            .as_mut()
            .ok_or_else(|| anyhow!("Swapchain OpenXR indisponible"))?;
        let img_idx = swapchain.acquire_image()?;
        swapchain.wait_image(xr::Duration::INFINITE)?;

        let target_image = match self.swapchain_images.get(img_idx as usize).copied() {
            Some(img) => img,
            None => {
                let _ = swapchain.release_image();
                return Err(anyhow!("Index image Swapchain hors limites"));
            }
        };

        let slot_idx = self.video_slot_cursor % 2;
        self.video_slot_cursor = self.video_slot_cursor.wrapping_add(1);
        let slot_cmd = self.video_slots[slot_idx].command_buffer;
        let slot_fence = self.video_slots[slot_idx].fence;
        let slot_waitable = self.video_slots[slot_idx].fence_waitable;

        let vk_res: Result<()> = (|| unsafe {
            if slot_waitable {
                self.vk_device
                    .wait_for_fences(&[slot_fence], true, FENCE_WAIT_TIMEOUT_NS)?;
            }
            if let Some((old_buf, old_mem)) = self.pending_dmabuf_cleanup[slot_idx].take() {
                self.vk_device.destroy_buffer(old_buf, None);
                self.vk_device.free_memory(old_mem, None);
            }

            let mut ext_buf_info = vk::ExternalMemoryBufferCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let buf_info = vk::BufferCreateInfo::default()
                .push_next(&mut ext_buf_info)
                .size(dmabuf.size as u64)
                .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let ext_buf = self.vk_device.create_buffer(&buf_info, None)?;

            let mem_reqs = self.vk_device.get_buffer_memory_requirements(ext_buf);
            let ext_fd_dev =
                ash::khr::external_memory_fd::Device::new(&self.vk_instance, &self.vk_device);
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            if let Err(e) = ext_fd_dev.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                dup_fd.as_raw_fd(),
                &mut fd_props,
            ) {
                self.vk_device.destroy_buffer(ext_buf, None);
                return Err(e.into());
            }
            let compat_bits = mem_reqs.memory_type_bits & fd_props.memory_type_bits;
            let mem_props = self
                .vk_instance
                .get_physical_device_memory_properties(self.phys_device);
            let mem_type = (0..mem_props.memory_type_count)
                .find(|&i| (compat_bits & (1 << i)) != 0)
                .ok_or_else(|| {
                    self.vk_device.destroy_buffer(ext_buf, None);
                    anyhow!("Aucun type mémoire Vulkan compatible DMA-BUF")
                })?;

            // Vulkan prend la propriété du fd uniquement si allocate_memory réussit
            let raw_fd = dup_fd.into_raw_fd();
            let mut import_info = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
                .fd(raw_fd);
            let alloc_info = vk::MemoryAllocateInfo::default()
                .push_next(&mut import_info)
                .allocation_size(mem_reqs.size.max(dmabuf.size as u64))
                .memory_type_index(mem_type);

            let ext_mem = match self.vk_device.allocate_memory(&alloc_info, None) {
                Ok(m) => m,
                Err(e) => {
                    // Fermer le fd via OwnedFd si allocate_memory a échoué
                    let _ = <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(raw_fd);
                    self.vk_device.destroy_buffer(ext_buf, None);
                    return Err(e.into());
                }
            };

            let mut dmabuf_guard = DmaBufImportGuard::new(&self.vk_device, ext_buf, ext_mem);
            self.vk_device.bind_buffer_memory(ext_buf, ext_mem, 0)?;

            self.vk_device
                .reset_command_buffer(slot_cmd, vk::CommandBufferResetFlags::empty())?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.vk_device
                .begin_command_buffer(slot_cmd, &begin_info)?;

            if let Some(ref wp) = self.warp_pipeline {
                wp.bind_external_buffer(&self.vk_device, slot_idx, ext_buf, dmabuf.size as u64);
                let push = GpuWarpPushConstants::with_strides(
                    self.width,
                    self.height,
                    true,
                    self.swap_rb,
                    k1,
                    k2,
                    fov_deg,
                    enhance,
                    dmabuf.y_stride,
                    dmabuf.uv_offset,
                    dmabuf.uv_stride,
                );
                wp.record_warp_and_copy_external(
                    &self.vk_device,
                    slot_cmd,
                    slot_idx,
                    target_image,
                    &push,
                );
            }

            self.vk_device.end_command_buffer(slot_cmd)?;
            self.video_slots[slot_idx].fence_waitable = false;
            self.vk_device.reset_fences(&[slot_fence])?;
            let cmd_buffers = [slot_cmd];
            let submit_info = [vk::SubmitInfo::default().command_buffers(&cmd_buffers)];
            self.vk_device
                .queue_submit(self.queue, &submit_info, slot_fence)?;
            self.video_slots[slot_idx].fence_waitable = true;
            dmabuf_guard.disarm();
            self.pending_dmabuf_cleanup[slot_idx] = Some((ext_buf, ext_mem));
            Ok(())
        })();

        let release_res = swapchain.release_image();
        vk_res?;
        release_res?;
        self.has_uploaded_video = true;
        Ok(())
    }

    /// Upload vidéo asynchrone double-bufférisé avec Compute Shader GPU (NV12/RGBA + Warp bilinéaire + Enhance).
    /// N'attend la fence du slot qu'au DÉBUT de la soumission (recouvrement CPU/GPU complet).
    #[allow(clippy::too_many_arguments)]
    pub fn upload_video_frame(
        &mut self,
        bytes: &[u8],
        is_nv12: bool,
        k1: f32,
        k2: f32,
        fov_deg: f32,
        enhance: GpuImageEnhanceParams,
    ) -> Result<()> {
        let swapchain = self
            .swapchain
            .as_mut()
            .ok_or_else(|| anyhow!("Swapchain OpenXR indisponible"))?;
        let img_idx = swapchain.acquire_image()?;
        swapchain.wait_image(xr::Duration::INFINITE)?;

        let target_image = match self.swapchain_images.get(img_idx as usize).copied() {
            Some(img) => img,
            None => {
                let _ = swapchain.release_image();
                return Err(anyhow!(
                    "Index image Swapchain hors limites ({} >= {})",
                    img_idx,
                    self.swapchain_images.len()
                ));
            }
        };

        let slot_idx = self.video_slot_cursor % 2;
        self.video_slot_cursor = self.video_slot_cursor.wrapping_add(1);
        let slot_cmd = self.video_slots[slot_idx].command_buffer;
        let slot_fence = self.video_slots[slot_idx].fence;
        let slot_buffer = self.video_slots[slot_idx].buffer;
        let slot_mapped_ptr = self.video_slots[slot_idx].mapped_ptr;
        let slot_size = self.video_slots[slot_idx].size;
        let slot_waitable = self.video_slots[slot_idx].fence_waitable;

        let enhance_active = enhance != GpuImageEnhanceParams::default();
        let use_compute = self.warp_pipeline.is_some()
            && (is_nv12 || k1.abs() > 1e-4 || k2.abs() > 1e-4 || self.swap_rb || enhance_active);
        let expected_bytes = if is_nv12 {
            (self.width as usize * self.height as usize * 3) / 2
        } else {
            slot_size
        };
        let copy_len = bytes.len().min(expected_bytes).min(slot_size);

        let vk_res: Result<()> = (|| unsafe {
            // Attendre uniquement que CE slot (N-2) ait fini sur le GPU
            if slot_waitable {
                self.vk_device
                    .wait_for_fences(&[slot_fence], true, FENCE_WAIT_TIMEOUT_NS)?;
            }
            if let Some((old_buf, old_mem)) = self.pending_dmabuf_cleanup[slot_idx].take() {
                self.vk_device.destroy_buffer(old_buf, None);
                self.vk_device.free_memory(old_mem, None);
            }

            if use_compute {
                // Copie linéaire directe dans le staging (NV12 = 1,5 octet/px, ou RGBA) ; le shader gère YUV/BGRA/Warp
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), slot_mapped_ptr, copy_len);
                if copy_len < expected_bytes.min(slot_size) {
                    std::ptr::write_bytes(
                        slot_mapped_ptr.add(copy_len),
                        0,
                        expected_bytes.min(slot_size) - copy_len,
                    );
                }
            } else if self.swap_rb {
                let dst = std::slice::from_raw_parts_mut(slot_mapped_ptr, slot_size);
                for (src_px, dst_px) in bytes[..copy_len]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst[..copy_len].as_chunks_mut::<4>().0.iter_mut())
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
                if copy_len < slot_size {
                    std::ptr::write_bytes(slot_mapped_ptr.add(copy_len), 0, slot_size - copy_len);
                }
            } else {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), slot_mapped_ptr, copy_len);
                if copy_len < slot_size {
                    std::ptr::write_bytes(slot_mapped_ptr.add(copy_len), 0, slot_size - copy_len);
                }
            }

            self.vk_device
                .reset_command_buffer(slot_cmd, vk::CommandBufferResetFlags::empty())?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.vk_device
                .begin_command_buffer(slot_cmd, &begin_info)?;

            if use_compute {
                if let Some(ref wp) = self.warp_pipeline {
                    let push = GpuWarpPushConstants::new(
                        self.width,
                        self.height,
                        is_nv12,
                        self.swap_rb,
                        k1,
                        k2,
                        fov_deg,
                        enhance,
                    );
                    wp.record_warp_and_copy(
                        &self.vk_device,
                        slot_cmd,
                        slot_idx,
                        target_image,
                        &push,
                    );
                }
            } else {
                record_buffer_to_image_copy(
                    &self.vk_device,
                    slot_cmd,
                    slot_buffer,
                    target_image,
                    self.width,
                    self.height,
                );
            }

            self.vk_device.end_command_buffer(slot_cmd)?;
            self.video_slots[slot_idx].fence_waitable = false;
            self.vk_device.reset_fences(&[slot_fence])?;
            let cmd_buffers = [slot_cmd];
            let submit_info = [vk::SubmitInfo::default().command_buffers(&cmd_buffers)];
            self.vk_device
                .queue_submit(self.queue, &submit_info, slot_fence)?;
            self.video_slots[slot_idx].fence_waitable = true;
            Ok(())
        })();

        let release_res = swapchain.release_image();
        vk_res?;
        release_res?;
        self.has_uploaded_video = true;
        Ok(())
    }

    /// Compatibilité directe pour upload RGBA sans warp (ex: mire standby).
    #[allow(dead_code)]
    pub fn upload_rgba_to_swapchain(&mut self, rgba_bytes: &[u8]) -> Result<()> {
        self.upload_video_frame(
            rgba_bytes,
            false,
            0.0,
            0.0,
            140.0,
            GpuImageEnhanceParams::default(),
        )
    }

    /// Upload asynchrone double-bufférisé de la texture transparente OSD / Menu VR vers `osd_swapchain`.
    pub fn upload_osd_rgba(&mut self, rgba_bytes: &[u8]) -> Result<()> {
        let swapchain = self
            .osd_swapchain
            .as_mut()
            .ok_or_else(|| anyhow!("OSD Swapchain OpenXR indisponible"))?;
        let img_idx = swapchain.acquire_image()?;
        swapchain.wait_image(xr::Duration::INFINITE)?;

        let target_image = match self.osd_swapchain_images.get(img_idx as usize).copied() {
            Some(img) => img,
            None => {
                let _ = swapchain.release_image();
                return Err(anyhow!(
                    "Index image OSD Swapchain hors limites ({} >= {})",
                    img_idx,
                    self.osd_swapchain_images.len()
                ));
            }
        };

        let slot_idx = self.osd_slot_cursor % 2;
        self.osd_slot_cursor = self.osd_slot_cursor.wrapping_add(1);
        let slot_cmd = self.osd_slots[slot_idx].command_buffer;
        let slot_fence = self.osd_slots[slot_idx].fence;
        let slot_buffer = self.osd_slots[slot_idx].buffer;
        let slot_mapped_ptr = self.osd_slots[slot_idx].mapped_ptr;
        let slot_size = self.osd_slots[slot_idx].size;
        let slot_waitable = self.osd_slots[slot_idx].fence_waitable;
        let copy_len = rgba_bytes.len().min(slot_size);
        let swap_rb = self.swap_rb;

        let vk_res: Result<()> = (|| unsafe {
            if slot_waitable {
                self.vk_device
                    .wait_for_fences(&[slot_fence], true, FENCE_WAIT_TIMEOUT_NS)?;
            }

            if swap_rb {
                let dst = std::slice::from_raw_parts_mut(slot_mapped_ptr, slot_size);
                for (src_px, dst_px) in rgba_bytes[..copy_len]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst[..copy_len].as_chunks_mut::<4>().0.iter_mut())
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
            } else {
                std::ptr::copy_nonoverlapping(rgba_bytes.as_ptr(), slot_mapped_ptr, copy_len);
            }
            if copy_len < slot_size {
                std::ptr::write_bytes(slot_mapped_ptr.add(copy_len), 0, slot_size - copy_len);
            }

            self.vk_device
                .reset_command_buffer(slot_cmd, vk::CommandBufferResetFlags::empty())?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.vk_device
                .begin_command_buffer(slot_cmd, &begin_info)?;

            record_buffer_to_image_copy(
                &self.vk_device,
                slot_cmd,
                slot_buffer,
                target_image,
                self.osd_width,
                self.osd_height,
            );

            self.vk_device.end_command_buffer(slot_cmd)?;
            self.osd_slots[slot_idx].fence_waitable = false;
            self.vk_device.reset_fences(&[slot_fence])?;
            let cmd_buffers = [slot_cmd];
            let submit_info = [vk::SubmitInfo::default().command_buffers(&cmd_buffers)];
            self.vk_device
                .queue_submit(self.queue, &submit_info, slot_fence)?;
            self.osd_slots[slot_idx].fence_waitable = true;
            Ok(())
        })();

        let release_res = swapchain.release_image();
        vk_res?;
        release_res?;
        self.has_uploaded_osd = true;
        Ok(())
    }

    /// Efface une seule fois la swapchain Passthrough (`64x64`) en noir 100 % transparent `RGBA(0,0,0,0)`
    /// afin qu'une `CompositionLayerProjection` transparente déclenche les caméras Passthrough en `ALPHA_BLEND`.
    pub fn ensure_passthrough_cleared(&mut self) -> Result<()> {
        if self.has_cleared_passthrough {
            return Ok(());
        }
        let swapchain = self
            .passthrough_swapchain
            .as_mut()
            .ok_or_else(|| anyhow!("Swapchain Passthrough indisponible"))?;
        let img_idx = swapchain.acquire_image()?;
        swapchain.wait_image(xr::Duration::INFINITE)?;

        let target_image = match self
            .passthrough_swapchain_images
            .get(img_idx as usize)
            .copied()
        {
            Some(img) => img,
            None => {
                let _ = swapchain.release_image();
                return Err(anyhow!("Index image Passthrough Swapchain hors limites"));
            }
        };

        let slot_cmd = self.osd_slots[0].command_buffer;
        let slot_fence = self.osd_slots[0].fence;
        let slot_waitable = self.osd_slots[0].fence_waitable;
        let vk_res: Result<()> = (|| unsafe {
            if slot_waitable {
                self.vk_device
                    .wait_for_fences(&[slot_fence], true, FENCE_WAIT_TIMEOUT_NS)?;
            }
            self.vk_device
                .reset_command_buffer(slot_cmd, vk::CommandBufferResetFlags::empty())?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.vk_device
                .begin_command_buffer(slot_cmd, &begin_info)?;

            let subresource_range = vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            };
            let to_dst = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .image(target_image)
                .subresource_range(subresource_range);
            self.vk_device.cmd_pipeline_barrier(
                slot_cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_dst],
            );

            let clear_color = vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 0.0],
            };
            self.vk_device.cmd_clear_color_image(
                slot_cmd,
                target_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &clear_color,
                &[subresource_range],
            );

            let to_color = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ)
                .image(target_image)
                .subresource_range(subresource_range);
            self.vk_device.cmd_pipeline_barrier(
                slot_cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_color],
            );

            self.vk_device.end_command_buffer(slot_cmd)?;
            self.osd_slots[0].fence_waitable = false;
            self.vk_device.reset_fences(&[slot_fence])?;
            let cmd_buffers = [slot_cmd];
            let submit_info = [vk::SubmitInfo::default().command_buffers(&cmd_buffers)];
            self.vk_device
                .queue_submit(self.queue, &submit_info, slot_fence)?;
            self.osd_slots[0].fence_waitable = true;
            self.vk_device
                .wait_for_fences(&[slot_fence], true, FENCE_WAIT_TIMEOUT_NS)?;
            Ok(())
        })();

        let release_res = swapchain.release_image();
        vk_res?;
        release_res?;
        self.has_cleared_passthrough = true;
        Ok(())
    }
}

unsafe fn record_buffer_to_image_copy(
    vk_device: &ash::Device,
    cmd: vk::CommandBuffer,
    src_buffer: vk::Buffer,
    target_image: vk::Image,
    width: u32,
    height: u32,
) {
    let subresource_range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };

    let barrier_to_dst = vk::ImageMemoryBarrier::default()
        .old_layout(vk::ImageLayout::UNDEFINED)
        .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .image(target_image)
        .subresource_range(subresource_range);

    vk_device.cmd_pipeline_barrier(
        cmd,
        vk::PipelineStageFlags::TOP_OF_PIPE,
        vk::PipelineStageFlags::TRANSFER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[barrier_to_dst],
    );

    let region = vk::BufferImageCopy {
        buffer_offset: 0,
        buffer_row_length: 0,
        buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        },
        image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
        image_extent: vk::Extent3D {
            width,
            height,
            depth: 1,
        },
    };

    vk_device.cmd_copy_buffer_to_image(
        cmd,
        src_buffer,
        target_image,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        &[region],
    );

    let barrier_to_color = vk::ImageMemoryBarrier::default()
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ)
        .image(target_image)
        .subresource_range(subresource_range);

    vk_device.cmd_pipeline_barrier(
        cmd,
        vk::PipelineStageFlags::TRANSFER,
        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[barrier_to_color],
    );
}

impl Drop for VulkanXrContext {
    fn drop(&mut self) {
        log::info!("[VulkanXrContext] Nettoyage ordonné des ressources OpenXR et Vulkan...");
        unsafe {
            let _ = self.vk_device.device_wait_idle();

            // 1. Détruire les swapchains OpenXR EN PREMIER (avant la session)
            drop(self.passthrough_swapchain.take());
            self.passthrough_swapchain_images.clear();
            drop(self.osd_swapchain.take());
            self.osd_swapchain_images.clear();
            drop(self.swapchain.take());
            self.swapchain_images.clear();

            // 2. Détruire frame_stream, frame_wait et session OpenXR (avant VkDevice)
            drop(self.frame_stream.take());
            drop(self.frame_wait.take());
            drop(self.session.take());

            let _ = self.vk_device.device_wait_idle();

            // 3. Libérer les éventuels DMA-BUF en vol, le pipeline compute warp GPU et les slots de staging
            for pending in &mut self.pending_dmabuf_cleanup {
                if let Some((buf, mem)) = pending.take() {
                    self.vk_device.destroy_buffer(buf, None);
                    self.vk_device.free_memory(mem, None);
                }
            }
            if let Some(wp) = self.warp_pipeline.take() {
                wp.destroy(&self.vk_device);
            }
            for slot in &mut self.video_slots {
                slot.destroy(&self.vk_device);
            }
            for slot in &mut self.osd_slots {
                slot.destroy(&self.vk_device);
            }
            self.vk_device.destroy_command_pool(self.command_pool, None);

            // 4. Détruire VkDevice et VkInstance
            self.vk_device.destroy_device(None);
            self.vk_instance.destroy_instance(None);
            log::info!("[VulkanXrContext] Ressources OpenXR/Vulkan libérées proprement.");
        }
    }
}
