// What every shader drawn through orng-gpu shares: the bindless set at set 0. Its layout is in
// src/bindless.rs.

[[vk::binding(0, 0)]] public SamplerState linearSampler;

// Indexed by texture slot.
[[vk::binding(1, 0)]] public Texture2D textures[];
