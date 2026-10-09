//! Sampler management for DX12.
//!
//! Nearly identical to the Vulkan sampler cache, with added descriptor heap management.
//!
//! stencil patch: adapters without bindless samplers (Resource Binding Tier 1)
//! keep the cache in a CPU-only heap and copy the samplers a draw binds into a
//! small shader-visible heap of their own ([`SamplerTableHeap`]).

use alloc::{boxed::Box, string::String, vec::Vec};

use hashbrown::{hash_map::Entry, HashMap};

use ordered_float::OrderedFloat;
use parking_lot::Mutex;
use windows::Win32::Graphics::Direct3D12::*;

use crate::dx12::HResult;

/// The index of a sampler in the global sampler heap.
///
/// This is a type-safe, transparent wrapper around a u32.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SamplerIndex(u32);

/// [`D3D12_SAMPLER_DESC`] is not hashable, so we wrap it in a newtype that is.
///
/// We use [`OrderedFloat`] to allow for floating point values to be compared and
/// hashed in a defined way.
#[derive(Debug, Copy, Clone)]
struct HashableSamplerDesc(D3D12_SAMPLER_DESC);

impl PartialEq for HashableSamplerDesc {
    fn eq(&self, other: &Self) -> bool {
        self.0.Filter == other.0.Filter
            && self.0.AddressU == other.0.AddressU
            && self.0.AddressV == other.0.AddressV
            && self.0.AddressW == other.0.AddressW
            && OrderedFloat(self.0.MipLODBias) == OrderedFloat(other.0.MipLODBias)
            && self.0.MaxAnisotropy == other.0.MaxAnisotropy
            && self.0.ComparisonFunc == other.0.ComparisonFunc
            && self.0.BorderColor.map(OrderedFloat) == other.0.BorderColor.map(OrderedFloat)
            && OrderedFloat(self.0.MinLOD) == OrderedFloat(other.0.MinLOD)
            && OrderedFloat(self.0.MaxLOD) == OrderedFloat(other.0.MaxLOD)
    }
}

impl Eq for HashableSamplerDesc {}

impl core::hash::Hash for HashableSamplerDesc {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.0.Filter.0.hash(state);
        self.0.AddressU.0.hash(state);
        self.0.AddressV.0.hash(state);
        self.0.AddressW.0.hash(state);
        OrderedFloat(self.0.MipLODBias).hash(state);
        self.0.MaxAnisotropy.hash(state);
        self.0.ComparisonFunc.0.hash(state);
        self.0.BorderColor.map(OrderedFloat).hash(state);
        OrderedFloat(self.0.MinLOD).hash(state);
        OrderedFloat(self.0.MaxLOD).hash(state);
    }
}

/// Entry in the sampler cache.
struct CacheEntry {
    index: SamplerIndex,
    ref_count: u32,
}

/// stencil patch: a shader-visible sampler heap holding exactly the samplers
/// of one sampler table, from its first descriptor on.
///
/// Every table starts at the start of its own heap because Parallels' D3D12
/// driver (Resource Binding Tier 1) reads sampler tables from the start of
/// the bound sampler heap whatever the table's handle says.
#[derive(Clone, Debug)]
pub(crate) struct SamplerTableHeap {
    /// The heap, to bind with `SetDescriptorHeaps`.
    pub heap: ID3D12DescriptorHeap,
    /// The table: the heap's first descriptor.
    pub gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
}

/// Container for the mutable management state of the sampler heap.
///
/// We have this separated, using interior mutability, to allow for the outside world
/// to access the heap directly without needing to take the lock.
pub(crate) struct SamplerHeapState {
    /// Mapping from the sampler description to the index within the heap and the refcount.
    mapping: HashMap<HashableSamplerDesc, CacheEntry>,
    /// List of free sampler indices.
    freelist: Vec<SamplerIndex>,
}

/// Global sampler heap for the device.
///
/// As D3D12 only allows 2048 samplers to be in a single heap, we need to cache
/// samplers aggressively and refer to them in shaders by index.
pub(crate) struct SamplerHeap {
    /// Mutable management state of the sampler heap.
    state: Mutex<SamplerHeapState>,

    /// The heap itself.
    ///
    /// stencil patch: shader-visible with bindless samplers. Without, a
    /// CPU-only heap the [`SamplerTableHeap`]s copy their samplers from.
    heap: ID3D12DescriptorHeap,
    /// The CPU-side handle to the first descriptor in the heap.
    ///
    /// Both the CPU and GPU handles point to the same descriptor, just in
    /// different contexts.
    heap_cpu_start_handle: D3D12_CPU_DESCRIPTOR_HANDLE,
    /// The GPU-side handle to the first descriptor in the heap.
    ///
    /// Both the CPU and GPU handles point to the same descriptor, just in
    /// different contexts.
    heap_gpu_start_handle: D3D12_GPU_DESCRIPTOR_HANDLE,

    /// This is the device-specific size of sampler descriptors.
    descriptor_stride: u32,

    /// stencil patch: the [`SamplerTableHeap`] of each sequence of samplers
    /// a draw has bound; `None` with bindless samplers.
    tables: Option<Mutex<HashMap<Box<[SamplerIndex]>, SamplerTableHeap>>>,
}

impl SamplerHeap {
    pub fn new(
        device: &ID3D12Device,
        private_caps: &super::PrivateCapabilities,
    ) -> Result<Self, crate::DeviceError> {
        profiling::scope!("SamplerHeap::new");

        // WARP can report this as 2M or more. We clamp it to 64k to be safe.
        const SAMPLER_HEAP_SIZE_CLAMP: u32 = 64 * 1024;

        let max_unique_samplers = private_caps
            .max_sampler_descriptor_heap_size
            .min(SAMPLER_HEAP_SIZE_CLAMP);

        // stencil patch: sampler tables copy from the cache, and copies want a
        // CPU-only source heap.
        let bindless = private_caps.bindless_samplers;
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            NumDescriptors: max_unique_samplers,
            Flags: if bindless {
                D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE
            } else {
                D3D12_DESCRIPTOR_HEAP_FLAG_NONE
            },
            NodeMask: 0,
        };
        let heap = unsafe { device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }
            .into_device_result("Failed to create global GPU-Visible Sampler Descriptor Heap")?;

        let heap_cpu_start_handle = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        // stencil patch: only shader-visible heaps have GPU handles.
        let heap_gpu_start_handle = if bindless {
            unsafe { heap.GetGPUDescriptorHandleForHeapStart() }
        } else {
            D3D12_GPU_DESCRIPTOR_HANDLE::default()
        };

        let descriptor_stride =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) };

        Ok(Self {
            state: Mutex::new(SamplerHeapState {
                mapping: HashMap::new(),
                // Reverse so that samplers get allocated starting from zero.
                freelist: (0..max_unique_samplers).map(SamplerIndex).rev().collect(),
            }),
            heap,
            heap_cpu_start_handle,
            heap_gpu_start_handle,
            descriptor_stride,
            tables: (!bindless).then(|| Mutex::new(HashMap::new())),
        })
    }

    /// Returns a reference to the raw descriptor heap.
    ///
    /// stencil patch: `None` without bindless samplers, whose passes bind a
    /// [`SamplerTableHeap`] per draw instead.
    pub fn heap(&self) -> Option<&ID3D12DescriptorHeap> {
        self.tables.is_none().then_some(&self.heap)
    }

    /// Returns a reference the handle to be bound to the descriptor table.
    ///
    /// stencil patch: bindless samplers only.
    pub fn gpu_descriptor_table(&self) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.heap_gpu_start_handle
    }

    /// Add a sampler with the given description to the heap.
    ///
    /// If the sampler already exists, the refcount is incremented and the existing index is returned.
    ///
    /// If the sampler does not exist, a new sampler is created and the index is returned.
    ///
    /// If the heap is full, an error is returned.
    pub fn create_sampler(
        &self,
        device: &ID3D12Device,
        desc: D3D12_SAMPLER_DESC,
    ) -> Result<SamplerIndex, crate::DeviceError> {
        profiling::scope!("SamplerHeap::create_sampler");

        let hashable_desc = HashableSamplerDesc(desc);

        // Eagarly dereference the lock to allow split borrows.
        let state = &mut *self.state.lock();

        // Lookup the sampler in the mapping.
        match state.mapping.entry(hashable_desc) {
            Entry::Occupied(occupied_entry) => {
                // We have found a match, so increment the refcount and return the index.
                let entry = occupied_entry.into_mut();
                entry.ref_count += 1;
                Ok(entry.index)
            }
            Entry::Vacant(vacant_entry) => {
                // We need to create a new sampler.

                // Try to get a new index from the freelist.
                let Some(index) = state.freelist.pop() else {
                    // If the freelist is empty, we have hit the maximum number of samplers.
                    log::error!("There is no more room in the global sampler heap for more unique samplers. Your device supports a maximum of {} unique samplers.", state.mapping.len());
                    return Err(crate::DeviceError::OutOfMemory);
                };

                // Compute the CPU side handle for the new sampler.
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: self.heap_cpu_start_handle.ptr
                        + self.descriptor_stride as usize * index.0 as usize,
                };

                unsafe {
                    device.CreateSampler(&desc, handle);
                }

                // Insert the new sampler into the mapping.
                vacant_entry.insert(CacheEntry {
                    index,
                    ref_count: 1,
                });

                Ok(index)
            }
        }
    }

    /// Decrement the refcount of the sampler with the given description.
    ///
    /// If the refcount reaches zero, the sampler is destroyed and the index is returned to the freelist.
    ///
    /// The provided index is checked against the index of the sampler with the given description, ensuring
    /// that there isn't a clerical error from the caller.
    pub fn destroy_sampler(&self, desc: D3D12_SAMPLER_DESC, provided_index: SamplerIndex) {
        profiling::scope!("SamplerHeap::destroy_sampler");

        // Eagarly dereference the lock to allow split borrows.
        let state = &mut *self.state.lock();

        // Get the index of the sampler to destroy.
        let Entry::Occupied(mut hash_map_entry) = state.mapping.entry(HashableSamplerDesc(desc))
        else {
            log::error!(
                "Tried to destroy a sampler that doesn't exist. Sampler description: {desc:#?}"
            );
            return;
        };
        let cache_entry = hash_map_entry.get_mut();

        // Ensure that the provided index matches the index of the sampler to destroy.
        assert_eq!(
            cache_entry.index, provided_index,
            "Mismatched sampler index, this is an implementation bug"
        );

        // Decrement the refcount of the sampler.
        cache_entry.ref_count -= 1;

        // If we are the last reference, remove the sampler from the mapping and return the index to the freelist.
        //
        // As samplers only exist as descriptors in the heap, there is nothing needed to be done to destroy the sampler.
        if cache_entry.ref_count == 0 {
            // stencil patch: the index may come back as another sampler, so
            // the table heaps holding this one go.
            if let Some(tables) = &self.tables {
                let index = cache_entry.index;
                tables
                    .lock()
                    .retain(|samplers, _| !samplers.contains(&index));
            }
            state.freelist.push(cache_entry.index);
            hash_map_entry.remove();
        }
    }

    /// stencil patch: the heap of the sampler table holding `samplers` (the
    /// samplers of a draw's bind groups, in register order), made on first use
    /// and kept while all of them live.
    ///
    /// Its descriptors are copies, so heaps a command list holds stay valid
    /// after the cache lets go of them.
    pub fn table_heap(
        &self,
        device: &ID3D12Device,
        samplers: &[SamplerIndex],
    ) -> Result<SamplerTableHeap, crate::DeviceError> {
        let tables = self
            .tables
            .as_ref()
            .expect("sampler table heaps exist only without bindless samplers");
        let mut tables = tables.lock();
        if let Some(table) = tables.get(samplers) {
            return Ok(table.clone());
        }
        profiling::scope!("SamplerHeap::table_heap");
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            NumDescriptors: samplers.len() as u32,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        let heap = unsafe { device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }
            .into_device_result("Sampler table heap creation")?;
        let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let stride = self.descriptor_stride as usize;
        for (slot, index) in samplers.iter().enumerate() {
            let src = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: self.heap_cpu_start_handle.ptr + stride * index.0 as usize,
            };
            let dst = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + stride * slot,
            };
            unsafe {
                device.CopyDescriptorsSimple(1, dst, src, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER)
            };
        }
        let table = SamplerTableHeap {
            gpu: unsafe { heap.GetGPUDescriptorHandleForHeapStart() },
            heap,
        };
        tables.insert(samplers.into(), table.clone());
        Ok(table)
    }
}

/// stencil patch: turns the HLSL naga writes for bindless samplers into
/// samplers in registers of their own, for pipeline layouts that bind a
/// sampler table. naga 30 always declares both sampler heaps and an index
/// buffer per group, and initializes each sampler from them:
///
/// ```hlsl
/// SamplerState nagaSamplerHeap[2048]: register(s0, space0);
/// SamplerComparisonState nagaComparisonSamplerHeap[2048]: register(s2048, space0);
/// StructuredBuffer<uint> nagaGroup1SamplerIndexArray : register(t3, space0);
/// static const SamplerState s = nagaSamplerHeap[nagaGroup1SamplerIndexArray[4]];
/// ```
///
/// Those layouts give each sampler its table register as its index (4 here),
/// so this drops the heaps and index buffers and declares
/// `SamplerState s : register(s4);`. Fails when the heaps or index buffers
/// are still used afterwards: binding arrays of samplers index them in
/// expressions, and those need bindless samplers.
pub(super) fn bind_sampler_registers(source: &str) -> Result<String, String> {
    /// Sampler type and the heap naga reads it from.
    const HEAPS: [(&str, &str); 2] = [
        ("SamplerState", "nagaSamplerHeap"),
        ("SamplerComparisonState", "nagaComparisonSamplerHeap"),
    ];
    const INDEX_BUFFER: &str = "StructuredBuffer<uint> ";
    let mut out = String::with_capacity(source.len());
    let mut index_buffers = Vec::new();
    'lines: for line in source.split_inclusive('\n') {
        let text = line.trim_end();
        if let Some(name) = text.strip_prefix(INDEX_BUFFER) {
            if let Some((name, _)) = name.split_once(" : register(") {
                if name.contains("SamplerIndexArray") {
                    index_buffers.push(name);
                    continue;
                }
            }
        }
        for (ty, heap) in HEAPS {
            let Some(rest) = text
                .strip_prefix(ty)
                .and_then(|rest| rest.strip_prefix(' '))
            else {
                continue;
            };
            if rest.starts_with(heap) && rest[heap.len()..].starts_with('[') {
                continue 'lines;
            }
        }
        if let Some(global) = text.strip_prefix("static const ") {
            for (ty, heap) in HEAPS {
                let Some((name, index)) = global
                    .strip_prefix(ty)
                    .and_then(|rest| rest.strip_prefix(' '))
                    .and_then(|rest| rest.split_once(" = "))
                else {
                    continue;
                };
                let Some(register) = index
                    .strip_prefix(heap)
                    .and_then(|rest| rest.strip_prefix('['))
                    .and_then(|rest| rest.strip_suffix("]];"))
                    .and_then(|rest| rest.rsplit_once('['))
                    .map(|(_, register)| register)
                    .filter(|register| register.bytes().all(|byte| byte.is_ascii_digit()))
                else {
                    continue;
                };
                out.push_str(ty);
                out.push(' ');
                out.push_str(name);
                out.push_str(" : register(s");
                out.push_str(register);
                out.push_str(");\n");
                continue 'lines;
            }
        }
        out.push_str(line);
    }
    let leftover = HEAPS
        .iter()
        .map(|&(_, heap)| heap)
        .chain(index_buffers)
        .find(|name| out.contains(name));
    match leftover {
        Some(name) => Err(format!(
            "HLSL: {name} is used beyond sampler declarations (binding arrays of samplers need Resource Binding Tier 2)"
        )),
        None => Ok(out),
    }
}
