// SPDX-License-Identifier: MIT
// Kiln layer: the host voxel writer's answers without a host (engine-hooks/install_engine_hooks.cpp, when no
// KfcRuntimeHost offered voxel_write_ready and voxel_write), for upstream test targets that compile the voxel writer
// (voxels/write_registered_voxel_grid.cpp, voxels/read_and_write_voxels.cpp) without the engine-hook installer. Those
// tests then check ShroudForge's own writer, as upstream has it.
#include "engine-hooks/install_engine_hooks.h"

namespace EngineHooks {
bool HostVoxelWriter() { return false; }
bool HostVoxelWriteReady() { return false; }
bool HostVoxelWrite(const std::int32_t*, const std::uint32_t*, const std::uint16_t*, std::size_t, std::uint32_t* outcome) {
    if (outcome) *outcome = 1;
    return false;
}
}
