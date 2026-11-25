use anyhow::{anyhow, Context, Result};
use ash::vk::{self, Handle};
use openxr as xr;
use std::ffi::CString;

/// Moteur de rendu OpenXR + Vulkan pour afficher le flux vidéo USB Sphere Link
/// dans les couches de composition OpenXR (`Equirect2`, `Cylinder`, ou `Quad`).
#[allow(dead_code)]
pub struct VulkanXrContext {
    pub vk_entry: ash::Entry,
    pub vk_instance: ash::Instance,
    pub vk_device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family_index: u32,
    pub command_pool: vk::CommandPool,
    pub command_buffer: vk::CommandBuffer,
    pub upload_fence: vk::Fence,
    pub staging_buffer: vk::Buffer,
    pub staging_memory: vk::DeviceMemory,
    pub staging_mapped_ptr: *mut u8,
    pub staging_size: usize,
    pub swap_rb: bool,
    pub swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    pub swapchain_images: Vec<vk::Image>,
    pub frame_stream: Option<xr::FrameStream<xr::Vulkan>>,
    pub frame_wait: Option<xr::FrameWaiter>,
    pub session: Option<xr::Session<xr::Vulkan>>,
    pub width: u32,
    pub height: u32,
}

/// Garde RAII empêchant toute fuite de ressources Vulkan/OpenXR si `VulkanXrContext::new` échoue en cours d'initialisation.
struct PartialVulkanInit {
    vk_instance: Option<ash::Instance>,
    vk_device: Option<ash::Device>,
    command_pool: Option<vk::CommandPool>,
    upload_fence: Option<vk::Fence>,
    staging_buffer: Option<vk::Buffer>,
    staging_memory: Option<vk::DeviceMemory>,
    staging_mapped_ptr: *mut u8,
    swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    frame_stream: Option<xr::FrameStream<xr::Vulkan>>,
    frame_wait: Option<xr::FrameWaiter>,
    session: Option<xr::Session<xr::Vulkan>>,
}

impl Default for PartialVulkanInit {
    fn default() -> Self {
        Self {
            vk_instance: None,
            vk_device: None,
            command_pool: None,
            upload_fence: None,
            staging_buffer: None,
            staging_memory: None,
            staging_mapped_ptr: std::ptr::null_mut(),
            swapchain: None,
            frame_stream: None,
            frame_wait: None,
            session: None,
        }
    }
}

impl Drop for PartialVulkanInit {
    fn drop(&mut self) {
        unsafe {
            if let Some(ref dev) = self.vk_device {
                let _ = dev.device_wait_idle();
            }
            drop(self.swapchain.take());
            drop(self.frame_stream.take());
            drop(self.frame_wait.take());
            drop(self.session.take());
            if let Some(ref dev) = self.vk_device {
                let _ = dev.device_wait_idle();
                if !self.staging_mapped_ptr.is_null() {
                    if let Some(mem) = self.staging_memory {
                        dev.unmap_memory(mem);
                    }
                    self.staging_mapped_ptr = std::ptr::null_mut();
                }
                if let Some(buf) = self.staging_buffer.take() {
                    dev.destroy_buffer(buf, None);
                }
                if let Some(mem) = self.staging_memory.take() {
                    dev.free_memory(mem, None);
                }
                if let Some(fence) = self.upload_fence.take() {
                    dev.destroy_fence(fence, None);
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
        let target_vk_version = vk::make_api_version(0, requested_major as u32, requested_minor as u32, 0);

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
        // Conformément à la spec Vulkan, toute file GRAPHICS supporte implicitement TRANSFER.
        let queue_family_index = queue_props
            .iter()
            .enumerate()
            .find_map(|(idx, info)| {
                if info.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
                    Some(idx as u32)
                } else {
                    None
                }
            })
            .ok_or_else(|| anyhow!("Aucune file Vulkan GRAPHICS trouvée"))?;

        let queue_priorities = [1.0f32];
        let queue_create_info = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&queue_priorities)];

        let device_create_info =
            vk::DeviceCreateInfo::default().queue_create_infos(&queue_create_info);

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

        let swapchain = init
            .session
            .as_ref()
            .unwrap()
            .create_swapchain(&xr::SwapchainCreateInfo {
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
            })?;
        let swapchain_images: Vec<vk::Image> = swapchain
            .enumerate_images()?
            .into_iter()
            .map(vk::Image::from_raw)
            .collect();
        init.swapchain = Some(swapchain);

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue_family_index)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { vk_device_ref.create_command_pool(&pool_info, None)? };
        init.command_pool = Some(command_pool);

        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let command_buffer = unsafe { vk_device_ref.allocate_command_buffers(&alloc_info)?[0] };

        let fence_info = vk::FenceCreateInfo::default();
        let upload_fence = unsafe { vk_device_ref.create_fence(&fence_info, None)? };
        init.upload_fence = Some(upload_fence);

        let buffer_info = vk::BufferCreateInfo::default()
            .size(staging_size as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = unsafe { vk_device_ref.create_buffer(&buffer_info, None)? };
        init.staging_buffer = Some(staging_buffer);
        let mem_reqs = unsafe { vk_device_ref.get_buffer_memory_requirements(staging_buffer) };
        let mem_props =
            unsafe { vk_instance_ref.get_physical_device_memory_properties(phys_device) };

        let memory_type_index = (0..mem_props.memory_type_count)
            .find(|&i| {
                let suitable = (mem_reqs.memory_type_bits & (1 << i)) != 0;
                let flags = mem_props.memory_types[i as usize].property_flags;
                suitable
                    && flags.contains(
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )
            })
            .ok_or_else(|| anyhow!("Aucune mémoire Vulkan HOST_VISIBLE | HOST_COHERENT trouvée"))?;

        let mem_alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(memory_type_index);
        let staging_memory = unsafe { vk_device_ref.allocate_memory(&mem_alloc, None)? };
        init.staging_memory = Some(staging_memory);
        unsafe { vk_device_ref.bind_buffer_memory(staging_buffer, staging_memory, 0)? };

        let staging_mapped_ptr = unsafe {
            vk_device_ref.map_memory(
                staging_memory,
                0,
                staging_size as u64,
                vk::MemoryMapFlags::empty(),
            )? as *mut u8
        };
        init.staging_mapped_ptr = staging_mapped_ptr;

        // Transférer la propriété hors de PartialVulkanInit (qui ne libérera rien en drop)
        let ctx = Self {
            vk_entry,
            vk_instance: init.vk_instance.take().unwrap(),
            vk_device: init.vk_device.take().unwrap(),
            queue,
            queue_family_index,
            command_pool: init.command_pool.take().unwrap(),
            command_buffer,
            upload_fence: init.upload_fence.take().unwrap(),
            staging_buffer: init.staging_buffer.take().unwrap(),
            staging_memory: init.staging_memory.take().unwrap(),
            staging_mapped_ptr: std::mem::replace(&mut init.staging_mapped_ptr, std::ptr::null_mut()),
            staging_size,
            swap_rb,
            session: init.session.take(),
            frame_wait: init.frame_wait.take(),
            frame_stream: init.frame_stream.take(),
            swapchain: init.swapchain.take(),
            swapchain_images,
            width,
            height,
        };
        Ok(ctx)
    }

    /// Copie les pixels RGBA de la frame vidéo dans l'image active du Swapchain OpenXR
    pub fn upload_rgba_to_swapchain(&mut self, rgba_bytes: &[u8]) -> Result<()> {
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

        let copy_len = rgba_bytes.len().min(self.staging_size);
        let swap_rb = self.swap_rb;

        let vk_res: Result<()> = (|| unsafe {
            if swap_rb {
                let dst = std::slice::from_raw_parts_mut(self.staging_mapped_ptr, self.staging_size);
                for (src_px, dst_px) in rgba_bytes[..copy_len]
                    .chunks_exact(4)
                    .zip(dst[..copy_len].chunks_exact_mut(4))
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
            } else {
                std::ptr::copy_nonoverlapping(
                    rgba_bytes.as_ptr(),
                    self.staging_mapped_ptr,
                    copy_len,
                );
            }
            if copy_len < self.staging_size {
                std::ptr::write_bytes(
                    self.staging_mapped_ptr.add(copy_len),
                    0,
                    self.staging_size - copy_len,
                );
            }

            self.vk_device
                .reset_command_buffer(self.command_buffer, vk::CommandBufferResetFlags::empty())?;

            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.vk_device
                .begin_command_buffer(self.command_buffer, &begin_info)?;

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

            self.vk_device.cmd_pipeline_barrier(
                self.command_buffer,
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
                    width: self.width,
                    height: self.height,
                    depth: 1,
                },
            };

            self.vk_device.cmd_copy_buffer_to_image(
                self.command_buffer,
                self.staging_buffer,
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

            self.vk_device.cmd_pipeline_barrier(
                self.command_buffer,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier_to_color],
            );

            self.vk_device.end_command_buffer(self.command_buffer)?;

            let cmd_buffers = [self.command_buffer];
            let submit_info = [vk::SubmitInfo::default().command_buffers(&cmd_buffers)];
            self.vk_device
                .reset_fences(&[self.upload_fence])?;
            self.vk_device
                .queue_submit(self.queue, &submit_info, self.upload_fence)?;
            self.vk_device
                .wait_for_fences(&[self.upload_fence], true, u64::MAX)?;

            Ok(())
        })();

        let release_res = swapchain.release_image();
        vk_res?;
        release_res?;
        Ok(())
    }
}

impl Drop for VulkanXrContext {
    fn drop(&mut self) {
        log::info!("[VulkanXrContext] Nettoyage ordonné des ressources OpenXR et Vulkan...");
        unsafe {
            // 1. Attendre l'inactivité complète de la file GPU
            let _ = self.vk_device.device_wait_idle();

            // 2. Détruire le swapchain OpenXR EN PREMIER (doit impérativement précéder la destruction de la session)
            drop(self.swapchain.take());
            self.swapchain_images.clear();

            // 3. Détruire frame_stream et frame_wait
            drop(self.frame_stream.take());
            drop(self.frame_wait.take());

            // 4. Détruire la session OpenXR (doit impérativement être détruite avant le VkDevice)
            drop(self.session.take());

            // 5. Attendre que le runtime et le pilote Vulkan aient achevé leurs libérations
            let _ = self.vk_device.device_wait_idle();

            // 6. Libérer les ressources de staging Vulkan
            if !self.staging_mapped_ptr.is_null() {
                self.vk_device.unmap_memory(self.staging_memory);
                self.staging_mapped_ptr = std::ptr::null_mut();
            }
            self.vk_device.destroy_buffer(self.staging_buffer, None);
            self.vk_device.free_memory(self.staging_memory, None);
            self.vk_device.destroy_fence(self.upload_fence, None);
            self.vk_device.destroy_command_pool(self.command_pool, None);

            // 7. Détruire le VkDevice et le VkInstance (conformément à XR_KHR_vulkan_enable2)
            self.vk_device.destroy_device(None);
            self.vk_instance.destroy_instance(None);
            log::info!("[VulkanXrContext] Ressources OpenXR/Vulkan libérées proprement.");
        }
    }
}
