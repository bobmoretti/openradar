//! Buffers that shaders read by address. There is no vertex input and no buffer descriptors:
//! a draw gets its geometry as [`GpuSlice`]s in its push constants.
//!
//! All of them live in video memory the CPU has mapped, so they are written in place with no
//! staging copy. That takes a GPU whose whole memory can be mapped (Resizable BAR), which
//! `Device::new` insists on.

use std::marker::PhantomData;

use ash::vk;
use bytemuck::{Pod, Zeroable};
use gpu_allocator::MemoryLocation;
use gpu_allocator::vulkan::{Allocation, AllocationCreateDesc, AllocationScheme, Allocator};

use super::FRAMES_IN_FLIGHT;
use super::device::Device;

/// Every upload starts on a multiple of this, which is enough for any type a shader can read.
const ALIGNMENT: u64 = 16;

/// A run of `T`s in GPU memory, laid out like `GpuSlice<T>` in `shaders/orng_gpu.slang` so it
/// can go straight into a pipeline's push constants. `T` must be laid out like the shader's
/// own `T`.
#[repr(C)]
pub struct GpuSlice<T> {
    address: vk::DeviceAddress,
    len: u32,
    padding: u32,
    element: PhantomData<fn() -> T>,
}

impl<T> GpuSlice<T> {
    fn new(address: vk::DeviceAddress, len: usize) -> Self {
        Self {
            address,
            len: len as u32,
            padding: 0,
            element: PhantomData,
        }
    }

    /// Number of elements.
    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn address(&self) -> vk::DeviceAddress {
        self.address
    }
}

impl<T> Clone for GpuSlice<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for GpuSlice<T> {}

// An address, a length and explicit padding: no uninitialized bytes, and any bit pattern is a
// value. `T` is only a marker.
unsafe impl<T: 'static> Zeroable for GpuSlice<T> {}
unsafe impl<T: 'static> Pod for GpuSlice<T> {}

/// Refers to a buffer made by `VulkanCore::create_buffer`. Stale handles (after unload) resolve
/// to nothing.
pub struct BufferHandle<T> {
    index: u32,
    generation: u32,
    element: PhantomData<fn() -> T>,
}

impl<T> Clone for BufferHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for BufferHandle<T> {}

/// What an index buffer can be made of.
pub trait Index: Pod {
    const TYPE: vk::IndexType;
}

impl Index for u16 {
    const TYPE: vk::IndexType = vk::IndexType::UINT16;
}

impl Index for u32 {
    const TYPE: vk::IndexType = vk::IndexType::UINT32;
}

/// A buffer in mapped video memory.
struct Mapped {
    buffer: vk::Buffer,
    allocation: Allocation,
    address: vk::DeviceAddress,
    size: u64,
}

impl Mapped {
    fn new(
        device: &Device,
        allocator: &mut Allocator,
        size: u64,
        usage: vk::BufferUsageFlags,
        name: &str,
    ) -> Self {
        let buffer_ci = vk::BufferCreateInfo::default()
            .size(size.max(1))
            .usage(usage | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.raw.create_buffer(&buffer_ci, None) }
            .unwrap_or_else(|err| panic!("Failed to create buffer {name}: {err}"));
        let requirements = unsafe { device.raw.get_buffer_memory_requirements(buffer) };
        let allocation = allocator
            .allocate(&AllocationCreateDesc {
                name,
                requirements,
                location: MemoryLocation::CpuToGpu,
                linear: true,
                allocation_scheme: AllocationScheme::GpuAllocatorManaged,
            })
            .unwrap_or_else(|err| panic!("Failed to allocate buffer {name}: {err}"));
        // The allocator settles for system memory when video memory runs out.
        assert!(
            allocation
                .memory_properties()
                .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL),
            "Out of mappable video memory for buffer {name}."
        );
        unsafe {
            device
                .raw
                .bind_buffer_memory(buffer, allocation.memory(), allocation.offset())
        }
        .unwrap_or_else(|err| panic!("Failed to bind buffer {name}: {err}"));
        device.set_name(buffer, name);
        let address_info = vk::BufferDeviceAddressInfo::default().buffer(buffer);
        let address = unsafe { device.raw.get_buffer_device_address(&address_info) };
        Self {
            buffer,
            allocation,
            address,
            size,
        }
    }

    /// Copies `bytes` in at `offset`. The memory is write-combined, so it is only ever written,
    /// front to back.
    fn write(&mut self, offset: u64, bytes: &[u8]) {
        assert!(offset + bytes.len() as u64 <= self.size);
        let base = self
            .allocation
            .mapped_ptr()
            .expect("Buffer memory is mapped.")
            .cast::<u8>();
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                base.as_ptr().add(offset as usize),
                bytes.len(),
            )
        };
    }

    /// # Safety
    /// The GPU must no longer be using the buffer.
    unsafe fn destroy(self, device: &Device, allocator: &mut Allocator) {
        unsafe { device.raw.destroy_buffer(self.buffer, None) };
        allocator
            .free(self.allocation)
            .expect("Failed to free buffer memory.");
    }
}

/// The buffers that last until they are unloaded.
pub(super) struct Buffers {
    slots: Vec<Slot>,
    free_slots: Vec<u32>,
    /// Unloaded buffers and the frame number at which they were unloaded.
    retired: Vec<(Mapped, u32)>,
}

struct Slot {
    generation: u32,
    buffer: Option<(Mapped, u32)>,
}

impl Buffers {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_slots: Vec::new(),
            retired: Vec::new(),
        }
    }

    pub fn create<T: Pod>(
        &mut self,
        device: &Device,
        allocator: &mut Allocator,
        data: &[T],
        name: &str,
    ) -> BufferHandle<T> {
        let bytes: &[u8] = bytemuck::cast_slice(data);
        let usage = vk::BufferUsageFlags::INDEX_BUFFER;
        let mut mapped = Mapped::new(device, allocator, bytes.len() as u64, usage, name);
        mapped.write(0, bytes);

        let index = self.free_slots.pop().unwrap_or_else(|| {
            self.slots.push(Slot {
                generation: 0,
                buffer: None,
            });
            self.slots.len() as u32 - 1
        });
        let slot = &mut self.slots[index as usize];
        slot.buffer = Some((mapped, data.len() as u32));
        BufferHandle {
            index,
            generation: slot.generation,
            element: PhantomData,
        }
    }

    pub fn get<T>(&self, handle: BufferHandle<T>) -> Option<GpuSlice<T>> {
        let (mapped, len) = self.resolve(handle)?;
        Some(GpuSlice::new(mapped.address, len as usize))
    }

    /// The Vulkan buffer and its number of elements.
    pub fn raw<T>(&self, handle: BufferHandle<T>) -> Option<(vk::Buffer, u32)> {
        self.resolve(handle)
            .map(|(mapped, len)| (mapped.buffer, len))
    }

    fn resolve<T>(&self, handle: BufferHandle<T>) -> Option<(&Mapped, u32)> {
        let slot = self.slots.get(handle.index as usize)?;
        match &slot.buffer {
            Some((mapped, len)) if slot.generation == handle.generation => Some((mapped, *len)),
            _ => None,
        }
    }

    /// Releases a buffer. `frame` is the number of the next frame to be submitted; the memory
    /// is freed once every earlier frame has finished.
    pub fn unload<T>(&mut self, handle: BufferHandle<T>, frame: u32) {
        if self.resolve(handle).is_none() {
            return;
        }
        let slot = &mut self.slots[handle.index as usize];
        slot.generation = slot.generation.wrapping_add(1);
        if let Some((mapped, _)) = slot.buffer.take() {
            self.retired.push((mapped, frame));
        }
        self.free_slots.push(handle.index);
    }

    /// Destroys unloaded buffers that no frame can still be using. `completed_frame` is a frame
    /// number whose fence has been waited on.
    pub fn retire(&mut self, device: &Device, allocator: &mut Allocator, completed_frame: u32) {
        let mut i = 0;
        while i < self.retired.len() {
            if completed_frame.wrapping_sub(self.retired[i].1) >= FRAMES_IN_FLIGHT as u32 {
                let (mapped, _) = self.retired.swap_remove(i);
                unsafe { mapped.destroy(device, allocator) };
            } else {
                i += 1;
            }
        }
    }

    /// # Safety
    /// The GPU must be idle.
    pub unsafe fn destroy(&mut self, device: &Device, allocator: &mut Allocator) {
        let live = self.slots.drain(..).filter_map(|slot| slot.buffer);
        for (mapped, _) in live.chain(self.retired.drain(..)) {
            unsafe { mapped.destroy(device, allocator) };
        }
        self.free_slots.clear();
    }
}

/// Where one frame slot's uploads go. Everything in it is gone when the slot's next frame
/// starts.
pub(super) struct Arena {
    mapped: Mapped,
    /// Bytes asked for this frame, including what didn't fit.
    used: u64,
}

impl Arena {
    pub const INITIAL_CAPACITY: u64 = 64 * 1024;

    pub fn new(device: &Device, allocator: &mut Allocator, slot: usize, capacity: u64) -> Self {
        let name = format!("Frame {slot} uploads");
        let usage = vk::BufferUsageFlags::empty();
        Self {
            mapped: Mapped::new(device, allocator, capacity, usage, &name),
            used: 0,
        }
    }

    pub fn capacity(&self) -> u64 {
        self.mapped.size
    }

    /// How much room this frame's uploads needed, whether or not they got it.
    pub fn used(&self) -> u64 {
        self.used
    }

    /// Forgets the previous frame's uploads. The GPU must have finished that frame.
    pub fn reset(&mut self) {
        self.used = 0;
    }

    /// Copies `data` in, if there is room left.
    pub fn upload<T: Pod>(&mut self, data: &[T]) -> Option<GpuSlice<T>> {
        let bytes: &[u8] = bytemuck::cast_slice(data);
        let offset = self.used.next_multiple_of(ALIGNMENT);
        self.used = offset + bytes.len() as u64;
        if self.used > self.capacity() {
            return None;
        }
        self.mapped.write(offset, bytes);
        Some(GpuSlice::new(self.mapped.address + offset, data.len()))
    }

    /// # Safety
    /// The GPU must no longer be using the arena.
    pub unsafe fn destroy(self, device: &Device, allocator: &mut Allocator) {
        unsafe { self.mapped.destroy(device, allocator) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_matches_the_shader_layout() {
        assert_eq!(size_of::<GpuSlice<[f32; 3]>>(), 16);
        assert_eq!(align_of::<GpuSlice<[f32; 3]>>(), 8);
        let slice = GpuSlice::<u8>::new(0x1122_3344_5566_7788, 9);
        let bytes = bytemuck::bytes_of(&slice);
        assert_eq!(bytes[..8], 0x1122_3344_5566_7788u64.to_ne_bytes());
        assert_eq!(bytes[8..12], 9u32.to_ne_bytes());
    }
}
