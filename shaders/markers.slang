// Draws anti-aliased SDF tactical radar symbols with dark contrast halos, translucent fills,
// crisp MIL-STD-2525 / Link-16-inspired frames, and optional hover/selection brackets.

import etch_gpu;

struct MarkerInstance {
    float4 color;       // linear RGBA
    float2 pos;         // world space, meters
    float headingRad;   // clockwise from north, radians
    float scale;        // relative icon scale
    uint shape;         // bits 0..3 category, 4..5 affiliation, 6.. flags
    uint3 padding;
};

struct Markers {
    GpuSlice<MarkerInstance> instances;
    float2 origin;      // world point at top-left of viewport, meters
    float2 worldToNdc;  // meters to NDC (y negated so north is up)
    float2 pxToNdc;     // physical pixels to NDC
    float radiusPx;     // base icon half-size in physical pixels
    float linePx;       // frame line thickness in physical pixels
    float strokePx;     // outer contrast border thickness in physical pixels (0 = none)
    float padding;
};

[[vk::push_constant]] ConstantBuffer<Markers> markers;

static const uint CAT_FIXED_WING  = 0u;
static const uint CAT_ROTARY_WING = 1u;
static const uint CAT_MISSILE     = 2u;
static const uint CAT_GROUND      = 3u;
static const uint CAT_SEA         = 4u;
static const uint CAT_BULLSEYE    = 5u;
static const uint CAT_OTHER       = 6u;

static const uint AFF_FRIENDLY = 0u;
static const uint AFF_HOSTILE  = 1u;
static const uint AFF_NEUTRAL  = 2u;
static const uint AFF_UNKNOWN  = 3u;

static const uint FLAG_AIR_DEFENSE = 1u << 6u;
static const uint FLAG_HOVERED     = 1u << 7u;
static const uint FLAG_SELECTED    = 1u << 8u;
static const uint FLAG_STACKED     = 1u << 9u;

struct VertexOut {
    float4 position : SV_Position;
    float2 localPx : TEXCOORD0; // pixels from center, +x east, +y north
    nointerpolation float4 color : COLOR0;
    nointerpolation float radiusPx : TEXCOORD1;
    nointerpolation float headingRad : TEXCOORD2;
    nointerpolation uint shape : TEXCOORD3;
};

[shader("vertex")]
VertexOut vertexMain(uint id: SV_VulkanVertexID, uint index: SV_VulkanInstanceID) {
    MarkerInstance inst = markers.instances.data[index];
    float r = markers.radiusPx * inst.scale;
    // Pad quad for bullseye ticks, selection brackets, stacked echo, line thickness, border, and AA.
    float stackPad = ((inst.shape & FLAG_STACKED) != 0u) ? 5.0 : 0.0;
    float quadHalf = r * 1.72 + markers.linePx * 0.5 + markers.strokePx + stackPad + 5.0;
    float2 corner = float2(id & 1, id >> 1) * 2.0 - 1.0;
    float2 screenOffset = corner * quadHalf;
    float2 centerNdc = (inst.pos - markers.origin) * markers.worldToNdc - 1.0;

    VertexOut out;
    out.position = float4(centerNdc + screenOffset * markers.pxToNdc, 0.0, 1.0);
    // Flip Y so +y points north (up on screen) in SDF space.
    out.localPx = float2(screenOffset.x, -screenOffset.y);
    out.color = inst.color;
    out.radiusPx = r;
    out.headingRad = inst.headingRad;
    out.shape = inst.shape;
    return out;
}

float sdSegment(float2 p, float2 a, float2 b) {
    float2 pa = p - a;
    float2 ba = b - a;
    float h = saturate(dot(pa, ba) / max(dot(ba, ba), 1e-6));
    return length(pa - ba * h);
}

float sdBox(float2 p, float2 b) {
    float2 d = abs(p) - b;
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0);
}

float sdRoundedBox(float2 p, float2 b, float rad) {
    return sdBox(p, b - rad) - rad;
}

float sdDiamond(float2 p, float r) {
    // Rotate 45 degrees for exact Euclidean distance to a diamond of half-diagonal r.
    float2 q = float2(p.x + p.y, p.y - p.x) * 0.70710678;
    return sdBox(q, float2(r * 0.70710678));
}

float sdOctagon(float2 p, float r) {
    return max(sdBox(p, float2(r * 0.88)), sdDiamond(p, r * 1.18));
}

// Open-bottom Link-16 / MIL-STD-2525 air frame: returns (strokeDist, fillSdf).
float2 airFrame(float2 p, float r, uint aff) {
    float2 q = float2(abs(p.x), p.y);
    if (aff == AFF_FRIENDLY) {
        // Semicircular top arch with vertical skirts.
        float skirt = -0.35 * r;
        float topArc = (p.y >= 0.0)
            ? abs(length(p) - r)
            : length(q - float2(r, 0.0));
        float leg = sdSegment(q, float2(r, 0.0), float2(r, skirt));
        float stroke = min(topArc, leg);
        float fill = max(length(float2(p.x, max(p.y, 0.0))) - r, skirt - p.y);
        return float2(stroke, fill);
    } else if (aff == AFF_HOSTILE) {
        // Peaked roof chevron with short vertical skirts.
        float skirt = -0.30 * r;
        float roof = sdSegment(q, float2(0.0, r), float2(r, 0.0));
        float leg = sdSegment(q, float2(r, 0.0), float2(r, skirt));
        float stroke = min(roof, leg);
        float fill = max(max((q.x + p.y - r) * 0.70710678, q.x - r), skirt - p.y);
        return float2(stroke, fill);
    } else if (aff == AFF_NEUTRAL) {
        // Flat-top rectangular arch.
        float w = 0.86 * r;
        float top = 0.86 * r;
        float skirt = -0.35 * r;
        float bar = sdSegment(q, float2(0.0, top), float2(w, top));
        float leg = sdSegment(q, float2(w, top), float2(w, skirt));
        float stroke = min(bar, leg);
        float fill = sdBox(p - float2(0.0, 0.5 * (top + skirt)), float2(w, 0.5 * (top - skirt)));
        return float2(stroke, fill);
    } else {
        // Unknown: chamfered / clipped top arch.
        float w = 0.92 * r;
        float top = 0.92 * r;
        float cut = 0.48 * r;
        float skirt = -0.35 * r;
        float s0 = sdSegment(q, float2(0.0, top), float2(cut, top));
        float s1 = sdSegment(q, float2(cut, top), float2(w, cut));
        float s2 = sdSegment(q, float2(w, cut), float2(w, skirt));
        float stroke = min(s0, min(s1, s2));
        float fill = max(
            max(q.x - w, p.y - top),
            max((q.x + p.y - (w + cut)) * 0.70710678, skirt - p.y)
        );
        return float2(stroke, fill);
    }
}

// Swept heading-oriented missile dart SDF (negative inside).
float sdMissileDart(float2 p, float r, float headingRad) {
    float s = sin(headingRad);
    float c = cos(headingRad);
    float2 m = float2(p.x * c - p.y * s, p.x * s + p.y * c);
    float2 q = float2(abs(m.x), m.y);
    float2 nose = float2(0.0, 1.08 * r);
    float2 wing = float2(0.64 * r, -0.78 * r);
    float2 notch = float2(0.0, -0.34 * r);

    float dLead = sdSegment(q, nose, wing);
    float dTrail = sdSegment(q, wing, notch);
    float d = min(dLead, dTrail);

    float2 eLead = wing - nose;
    float2 eTrail = notch - wing;
    float sLead = eLead.x * (q.y - nose.y) - eLead.y * (q.x - nose.x);
    float sTrail = eTrail.x * (q.y - wing.y) - eTrail.y * (q.x - wing.x);
    bool inside = (sLead >= 0.0) && (sTrail >= 0.0);
    return inside ? -d : d;
}

// Four corner brackets around an icon for hover / selection feedback.
float sdSelectionBrackets(float2 p, float r) {
    float2 q = abs(p);
    float e = 1.40 * r;
    float arm = 0.44 * r;
    float h = sdSegment(q, float2(e - arm, e), float2(e, e));
    float v = sdSegment(q, float2(e, e - arm), float2(e, e));
    return min(h, v);
}

// Porter-Duff source-over for premultiplied colors.
float4 over(float4 src, float4 dst) {
    return src + dst * (1.0 - src.a);
}

[shader("fragment")]
float4 fragmentMain(VertexOut in) : SV_Target {
    float2 p = in.localPx;
    float2 q = float2(abs(p.x), p.y);
    float r = in.radiusPx;
    float halfLine = markers.linePx * 0.5;
    float borderPx = markers.strokePx;

    uint cat = in.shape & 0xfu;
    uint aff = (in.shape >> 4u) & 0x3u;
    bool airDefense = (in.shape & FLAG_AIR_DEFENSE) != 0u;
    bool hovered = (in.shape & FLAG_HOVERED) != 0u;
    bool selected = (in.shape & FLAG_SELECTED) != 0u;
    bool stacked = (in.shape & FLAG_STACKED) != 0u;

    float dStroke = 1e6;
    float dFill = 1e6;
    float dPip = 1e6;
    float dAccent = 1e6;
    float fillStrength = 0.34;
    float backingStrength = 0.44;

    if (cat == CAT_FIXED_WING || cat == CAT_ROTARY_WING) {
        float2 frame = airFrame(p, r, aff);
        dStroke = frame.x;
        dFill = frame.y;
        // Omit center pip on stacked formation clusters so the count sits cleanly inside.
        if (!stacked) {
            dPip = length(p) - max(1.85, halfLine * 1.45);
        }
        if (cat == CAT_ROTARY_WING && !stacked) {
            // Miniature rotor bowtie inside the upper frame.
            float blade = sdSegment(q, float2(0.0, 0.34 * r), float2(0.48 * r, 0.34 * r));
            float mast = sdSegment(q, float2(0.0, 0.18 * r), float2(0.0, 0.50 * r));
            float tip = sdSegment(q, float2(0.48 * r, 0.25 * r), float2(0.48 * r, 0.43 * r));
            dAccent = min(blade, min(mast, tip));
        }
    } else if (cat == CAT_MISSILE) {
        float dart = sdMissileDart(p, r, in.headingRad);
        dFill = dart;
        dStroke = abs(dart);
        fillStrength = 0.94;
        backingStrength = 0.90;
    } else if (cat == CAT_GROUND) {
        if (aff == AFF_FRIENDLY) {
            dFill = sdRoundedBox(p, float2(0.92 * r, 0.70 * r), 0.22 * r);
        } else if (aff == AFF_HOSTILE) {
            dFill = sdDiamond(p, 0.98 * r);
        } else if (aff == AFF_NEUTRAL) {
            dFill = sdBox(p, float2(0.76 * r, 0.76 * r));
        } else {
            dFill = sdOctagon(p, 0.86 * r);
        }
        dStroke = abs(dFill);
        fillStrength = 0.38;
        backingStrength = 0.52;
        if (airDefense) {
            // Crisp inverted-V SAM / radar peak inside ground frame.
            dAccent = sdSegment(q, float2(0.0, 0.38 * r), float2(0.44 * r, -0.24 * r));
        } else {
            dPip = length(p) - max(1.35, halfLine * 1.05);
        }
    } else if (cat == CAT_SEA) {
        if (aff == AFF_FRIENDLY) {
            dFill = length(p) - 0.88 * r;
        } else if (aff == AFF_HOSTILE) {
            dFill = sdDiamond(p, 1.0 * r);
        } else if (aff == AFF_NEUTRAL) {
            dFill = sdBox(p, float2(0.80 * r, 0.80 * r));
        } else {
            dFill = sdOctagon(p, 0.90 * r);
        }
        dStroke = abs(dFill);
        fillStrength = 0.36;
        backingStrength = 0.48;
        dAccent = sdSegment(q, float2(0.0, 0.0), float2(0.54 * r, 0.0));
    } else if (cat == CAT_BULLSEYE) {
        float outerRing = abs(length(p) - 0.92 * r);
        float innerRing = abs(length(p) - 0.44 * r);
        float2 aq = abs(p);
        float tickH = sdSegment(aq, float2(0.74 * r, 0.0), float2(1.28 * r, 0.0));
        float tickV = sdSegment(aq, float2(0.0, 0.74 * r), float2(0.0, 1.28 * r));
        dStroke = min(min(outerRing, innerRing), min(tickH, tickV));
        dPip = length(p) - max(1.8, halfLine * 1.4);
        backingStrength = 0.0;
    } else {
        // Other (chaff, flares, scenery): subtle small diamond.
        dFill = sdDiamond(p, 0.84 * r);
        dStroke = abs(dFill);
        fillStrength = 0.24;
        backingStrength = 0.35;
    }

    float3 rgb = in.color.rgb;
    float3 haloRgb = float3(0.008, 0.012, 0.020); // deep high-contrast slate-black in linear space

    // Combined distance to primary ink (line, accent, pip) for contrast border stroke.
    float dInk = min(dStroke - halfLine, min(dAccent - halfLine * 0.82, dPip));
    float dHalo = (cat == CAT_MISSILE) ? min(dFill, dInk) : dInk;

    float4 outColor = float4(0.0);

    // 0. Echoed secondary frame behind stacked multi-ship formation clusters.
    if (stacked && (cat == CAT_FIXED_WING || cat == CAT_ROTARY_WING)) {
        float2 echoP = p - float2(-3.4, 2.8);
        float2 echoFrame = airFrame(echoP, r, aff);
        float dEchoLine = echoFrame.x - halfLine * 0.88;
        if (borderPx > 0.001) {
            float eh = saturate(0.5 - (dEchoLine - borderPx * 0.85)) * 0.82;
            outColor = over(float4(haloRgb * eh, eh), outColor);
        }
        float ef = saturate(0.5 - echoFrame.y) * 0.16;
        outColor = over(float4(rgb * ef, ef), outColor);
        float es = saturate(0.5 - dEchoLine) * 0.65;
        outColor = over(float4(rgb * es, es), outColor);
    }

    // 1. Subtle dark backing inside filled frames so translucent tints pop off bright charts.
    if (backingStrength > 0.0) {
        float backAlpha = saturate(0.5 - dFill) * backingStrength;
        outColor = over(float4(haloRgb * backAlpha, backAlpha), outColor);
    }

    // 2. Crisp dark outer contrast border stroke around frame lines, accents, and pips.
    if (borderPx > 0.001) {
        float haloAlpha = saturate(0.5 - (dHalo - borderPx)) * 0.92;
        outColor = over(float4(haloRgb * haloAlpha, haloAlpha), outColor);
    }

    // 3. Translucent inner tint fill (or bright solid core for missiles).
    float fillAlpha = saturate(0.5 - dFill) * fillStrength;
    outColor = over(float4(rgb * fillAlpha, fillAlpha), outColor);

    // 4. Vivid primary line & secondary accent with subtle luminance lift for legibility.
    float strokeAlpha = saturate(0.5 - (dStroke - halfLine));
    float accentAlpha = saturate(0.5 - (dAccent - halfLine * 0.84));
    float frameAlpha = max(strokeAlpha, accentAlpha * 0.95);
    float lift = (cat == CAT_MISSILE) ? 0.30 : 0.14;
    float3 strokeRgb = lerp(rgb, float3(1.0), lift);
    outColor = over(float4(strokeRgb * frameAlpha, frameAlpha), outColor);

    // 5. Crisp bright center pip.
    float pipAlpha = saturate(0.5 - dPip);
    float3 pipRgb = lerp(rgb, float3(1.0), 0.45);
    outColor = over(float4(pipRgb * pipAlpha, pipAlpha), outColor);

    // 6. Hover / selection corner brackets.
    if (hovered || selected) {
        float dBrk = sdSelectionBrackets(p, r);
        float brkHalf = halfLine * (selected ? 1.05 : 0.85);
        if (borderPx > 0.001) {
            float brkHalo = saturate(0.5 - (dBrk - brkHalf - borderPx)) * 0.85;
            outColor = over(float4(haloRgb * brkHalo, brkHalo), outColor);
        }
        float brkAlpha = saturate(0.5 - (dBrk - brkHalf)) * (selected ? 0.98 : 0.72);
        float3 brkRgb = selected ? float3(1.0) : lerp(rgb, float3(1.0), 0.70);
        outColor = over(float4(brkRgb * brkAlpha, brkAlpha), outColor);
    }

    if (outColor.a <= 0.001) {
        discard;
    }
    return outColor;
}
