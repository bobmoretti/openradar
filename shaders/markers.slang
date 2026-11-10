// Draws a small diamond at each entity's place on the map.

import orng_gpu;

struct Markers {
    GpuSlice<float2> positions; // one per entity: world space, meters
    GpuSlice<float2> shape;     // the diamond's corners, in units of its half-size
    float4 color;
    float2 origin;              // world point at the top-left corner of the screen
    float2 scale;               // meters to NDC
    float2 size;                // half-size in NDC
    float2 padding;
};

[[vk::push_constant]] ConstantBuffer<Markers> markers;

[shader("vertex")]
float4 vertexMain(uint corner: SV_VulkanVertexID, uint entity: SV_VulkanInstanceID) : SV_Position {
    float2 center = (markers.positions.data[entity] - markers.origin) * markers.scale - 1.0;
    return float4(center + markers.shape.data[corner] * markers.size, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target {
    return markers.color;
}
