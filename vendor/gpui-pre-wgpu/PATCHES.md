# Patches to gpui-pre-wgpu 0.3.12

Base: the published `gpui-pre-wgpu` 0.3.12 (`src`, `Cargo.toml` without the
`[[bench]]` target, whose file is not vendored, and the license). This is the
renderer of Linux and FreeBSD.

## Filtering images by alpha (#1303)

The sprite atlas holds images and color glyphs with straight alpha. Upstream
draws them (`fs_poly_sprite`) with the linear sampler, which mixes color and
alpha separately, so when an image is drawn at another size the color of
transparent texels darkens or tints the edges next to them.
`sample_by_alpha` reads the same four texels itself and weights their colors
by alpha. `gpui-pre-windows` has the same change in `shaders.hlsl`.

The four texels are clamped to the sprite's own tile. The atlas packs images
side by side without padding, so an enlarged image would otherwise take its
neighbor's color at the sides, fully where its own edge is transparent
(upstream's sampler does so in part).

`scripts/e2e/transparent_edges_gui.py` fails without it. Check it when
updating `gpui-pre`: the unpatched crate builds and runs just as well.
