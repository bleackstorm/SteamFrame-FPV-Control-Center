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
    pub swapchain: Option<xr::Swapchain<xr::Vulkan>>,
    pub swapchain_images: Vec<vk::Image>,
    pub frame_stream: Option<xr::FrameStream<xr::Vulkan>>,
    pub frame_wait: Option<xr::FrameWaiter>,
    pub session: Option<xr::Session<xr::Vulkan>>,
    pub width: u32,
    pub height: u32,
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
        let reqs = xr_instance
            .graphics_requirements::<xr::Vulkan>(system)
            .context("Impossible de récupérer les prérequis Vulkan OpenXR")?;

        let target_vk_version = vk::make_api_version(0, 1, 1, 0);
        if reqs.min_api_version_supported > xr::Version::new(1, 1, 0) {
            log::warn!(
                "Version Vulkan minimale requise par le runtime : {:?}",
                reqs.min_api_version_supported
            );
        }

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

        let vk_instance = unsafe {
            ash::Instance::load(
                vk_entry.static_fn(),
                vk::Instance::from_raw(vk_instance_raw as u64),
            )
        };

        let phys_device_raw = unsafe {
            xr_instance
                .vulkan_graphics_device(system, vk_instance.handle().as_raw() as _)
                .context("Impossible d'obtenir le VkPhysicalDevice pour le Steam Frame")?
        };
        let phys_device = vk::PhysicalDevice::from_raw(phys_device_raw as u64);

        let queue_props =
            unsafe { vk_instance.get_physical_device_queue_family_properties(phys_device) };
        let queue_family_index = queue_props
            .iter()
            .enumerate()
            .find_map(|(idx, info)| {
                if info.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && info.queue_flags.contains(vk::QueueFlags::TRANSFER)
                {
                    Some(idx as u32)
                } else {
                    None
                }
            })
            .ok_or_else(|| anyhow!("Aucune file Vulkan GRAPHICS + TRANSFER trouvée"))?;

        let queue_priorities = [1.0f32];
        let queue_create_info = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&queue_priorities)];

        let device_create_info =
            vk::DeviceCreateInfo::default().queue_create_infos(&queue_create_info);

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

        let vk_device = unsafe {
            ash::Device::load(
                vk_instance.fp_v1_0(),
                vk::Device::from_raw(vk_device_raw as u64),
            )
        };

        let queue = unsafe { vk_device.get_device_queue(queue_family_index, 0) };

        let (session, frame_wait, frame_stream) = unsafe {
            xr_instance
                .create_session::<xr::Vulkan>(
                    system,
                    &xr::vulkan::SessionCreateInfo {
                        instance: vk_instance.handle().as_raw() as _,
                        physical_device: phys_device.as_raw() as _,
                        device: vk_device.handle().as_raw() as _,
                        queue_family_index,
                        queue_index: 0,
                    },
                )
                .context("Impossible de créer la session OpenXR Vulkan")?
        };

        let formats = session.enumerate_swapchain_formats()?;
        let format = if formats.contains(&(vk::Format::R8G8B8A8_SRGB.as_raw() as u32)) {
            vk::Format::R8G8B8A8_SRGB.as_raw() as u32
        } else if formats.contains(&(vk::Format::R8G8B8A8_UNORM.as_raw() as u32)) {
            vk::Format::R8G8B8A8_UNORM.as_raw() as u32
        } else {
            *formats
                .first()
                .ok_or_else(|| anyhow!("Aucun format de Swapchain supporté"))?
        };

        let swapchain = session.create_swapchain(&xr::SwapchainCreateInfo {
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
            .map(|raw| vk::Image::from_raw(raw))
            .collect();

        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(queue_family_index)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { vk_device.create_command_pool(&pool_info, None)? };

        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let command_buffer = unsafe { vk_device.allocate_command_buffers(&alloc_info)?[0] };

        let fence_info = vk::FenceCreateInfo::default();
        let upload_fence = unsafe { vk_device.create_fence(&fence_info, None)? };

        let staging_size = (width * height * 4) as usize;
        let buffer_info = vk::BufferCreateInfo::default()
            .size(staging_size as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging_buffer = unsafe { vk_device.create_buffer(&buffer_info, None)? };
        let mem_reqs = unsafe { vk_device.get_buffer_memory_requirements(staging_buffer) };
        let mem_props =
            unsafe { vk_instance.get_physical_device_memory_properties(phys_device) };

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
        let staging_memory = unsafe { vk_device.allocate_memory(&mem_alloc, None)? };
        unsafe { vk_device.bind_buffer_memory(staging_buffer, staging_memory, 0)? };

        let staging_mapped_ptr = unsafe {
            vk_device.map_memory(
                staging_memory,
                0,
                staging_size as u64,
                vk::MemoryMapFlags::empty(),
            )? as *mut u8
        };

        Ok(Self {
            vk_entry,
            vk_instance,
            vk_device,
            queue,
            queue_family_index,
            command_pool,
            command_buffer,
            upload_fence,
            staging_buffer,
            staging_memory,
            staging_mapped_ptr,
            staging_size,
            session: Some(session),
            frame_wait: Some(frame_wait),
            frame_stream: Some(frame_stream),
            swapchain: Some(swapchain),
            swapchain_images,
            width,
            height,
        })
    }

    /// Copie les pixels RGBA de la frame vidéo dans l'image active du Swapchain OpenXR
    pub fn upload_rgba_to_swapchain(&mut self, rgba_bytes: &[u8]) -> Result<()> {
        let swapchain = self
            .swapchain
            .as_mut()
            .ok_or_else(|| anyhow!("Swapchain OpenXR indisponible"))?;
        let img_idx = swapchain.acquire_image()?;
        swapchain.wait_image(xr::Duration::INFINITE)?;

        let copy_len = rgba_bytes.len().min(self.staging_size);
        let target_image = self.swapchain_images[img_idx as usize];

        let vk_res: Result<()> = (|| unsafe {
            std::ptr::copy_nonoverlapping(rgba_bytes.as_ptr(), self.staging_mapped_ptr, copy_len);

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
