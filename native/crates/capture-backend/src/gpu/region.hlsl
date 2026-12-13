// Average colour of one screen region, computed on the GPU.
//
// One thread group per region. The group reads at most MaxSamples pixels of its
// rectangle, accumulates in linear light, reduces across the 64 lanes in shared
// memory, and lane 0 writes one sRGB-encoded float4. The CPU reads
// regions * 16 bytes, never the frame itself.

Texture2D<float4> Source : register(t0);
StructuredBuffer<uint4> Rects : register(t1);
RWStructuredBuffer<float4> Colors : register(u0);

cbuffer Params : register(b0)
{
    uint RegionCount;
    uint SourceWidth;
    uint SourceHeight;
    uint IsHdr;        // 1 when Source is FP16 scRGB (already linear)
    uint MaxSamples;   // per-region sample cap
    uint _pad0;
    uint _pad1;
    uint _pad2;
};

static const uint GROUP = 64;

// Shader model 5 has no component-wise ternary, so the branch is a lerp on a
// per-channel step. Written this way rather than with select(), which is SM6+.
float3 srgb_to_linear(float3 c)
{
    c = saturate(c);
    float3 low = c / 12.92;
    float3 high = pow((c + 0.055) / 1.055, 2.4);
    return lerp(low, high, step(0.04045, c));
}

float3 linear_to_srgb(float3 c)
{
    // HDR content can exceed 1.0; the display cannot, so clip before encoding.
    c = saturate(c);
    float3 low = c * 12.92;
    float3 high = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return lerp(low, high, step(0.0031308, c));
}

groupshared float3 SharedSum[GROUP];
groupshared uint SharedCount[GROUP];

[numthreads(GROUP, 1, 1)]
void main(uint3 group : SV_GroupID, uint3 thread : SV_GroupThreadID)
{
    uint lane = thread.x;
    SharedSum[lane] = float3(0.0, 0.0, 0.0);
    SharedCount[lane] = 0;
    GroupMemoryBarrierWithGroupSync();

    // Deliberately not an early return: every lane must reach the barriers below.
    if (group.x < RegionCount)
    {
        uint4 rect = Rects[group.x];
        uint x0 = min(rect.x, SourceWidth);
        uint y0 = min(rect.y, SourceHeight);
        uint x1 = min(rect.z, SourceWidth);
        uint y1 = min(rect.w, SourceHeight);

        uint width = (x1 > x0) ? (x1 - x0) : 1;
        uint height = (y1 > y0) ? (y1 - y0) : 1;
        uint total = width * height;

        uint samples = min(total, MaxSamples);
        uint step = max(1u, total / samples);

        float3 sum = float3(0.0, 0.0, 0.0);
        uint taken = 0u;

        for (uint index = lane; index < samples; index += GROUP)
        {
            uint offset = index * step;
            uint px = x0 + (offset % width);
            uint py = y0 + (offset / width);
            float3 sample = Source.Load(int3(px, py, 0)).rgb;
            if (IsHdr == 0)
            {
                sample = srgb_to_linear(sample);
            }
            sum += sample;
            taken++;
        }

        SharedSum[lane] = sum;
        SharedCount[lane] = taken;
    }

    GroupMemoryBarrierWithGroupSync();

    // Tree reduction across the 64 lanes.
    for (uint stride = GROUP / 2; stride > 0; stride >>= 1)
    {
        if (lane < stride)
        {
            SharedSum[lane] += SharedSum[lane + stride];
            SharedCount[lane] += SharedCount[lane + stride];
        }
        GroupMemoryBarrierWithGroupSync();
    }

    if (lane == 0 && group.x < RegionCount)
    {
        float3 average = (SharedCount[0] > 0)
            ? SharedSum[0] / (float)SharedCount[0]
            : float3(0.0, 0.0, 0.0);
        Colors[group.x] = float4(linear_to_srgb(average), 1.0);
    }
}
