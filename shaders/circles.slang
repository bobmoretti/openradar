// Draws anti-aliased SDF world-space rings (bullseye range rings, threat circles)
// with screen-space pixel stroke thickness.

import orng_gpu;

struct CircleInstance {
    float4 color;   // linear RGBA (straight alpha)
    float2 center;  // world meters
    float radiusM;  // world meters
    float widthPx;  // stroke thickness in physical pixels
};

struct Circles {
    GpuSlice<CircleInstance> instances;
    float2 origin;      // world point at top-left of viewport, meters
    float2 worldToPx;   // meters to physical pixels (y negated so north is up)
    float2 pxToNdc;     // physical pixels to NDC
    float2 viewportPx;  // viewport size in physical pixels
    float scalePxPerM;  // camera.scale()
    float padding;
};

[[vk::push_constant]] ConstantBuffer<Circles> circles;

struct VertexOut {
    float4 position : SV_Position;
    float2 fromCenter : TEXCOORD0; // physical pixels from circle center
    nointerpolation float4 color : COLOR0;
    nointerpolation float radiusPx : TEXCOORD1;
    nointerpolation float halfWidth : TEXCOORD2;
};

[shader("vertex")]
VertexOut vertexMain(uint id: SV_VulkanVertexID, uint index: SV_VulkanInstanceID) {
    CircleInstance inst = circles.instances.data[index];
    float2 centerPx = (inst.center - circles.origin) * circles.worldToPx;
    float radiusPx = inst.radiusM * circles.scalePxPerM;
    float halfWidth = inst.widthPx * 0.5;
    float extent = radiusPx + halfWidth + 2.0;

    // Clip bounding box to the viewport so huge zoomed-in rings stay fast to rasterize.
    float2 bMin = max(centerPx - extent, float2(-2.0));
    float2 bMax = min(centerPx + extent, circles.viewportPx + 2.0);

    VertexOut out;
    out.color = inst.color;
    out.radiusPx = radiusPx;
    out.halfWidth = halfWidth;

    if (radiusPx < 0.5 || bMin.x >= bMax.x || bMin.y >= bMax.y) {
        out.position = float4(2.0, 2.0, 0.0, 1.0);
        out.fromCenter = float2(0.0);
        return out;
    }

    float2 corner = float2(id & 1u, id >> 1u);
    float2 screenPos = lerp(bMin, bMax, corner);
    out.position = float4(screenPos * circles.pxToNdc - 1.0, 0.0, 1.0);
    out.fromCenter = screenPos - centerPx;
    return out;
}

[shader("fragment")]
float4 fragmentMain(VertexOut in) : SV_Target {
    float d = abs(length(in.fromCenter) - in.radiusPx) - in.halfWidth;
    float a = saturate(0.5 - d) * in.color.a;
    if (a <= 0.001) {
        discard;
    }
    return float4(in.color.rgb * a, a);
}
