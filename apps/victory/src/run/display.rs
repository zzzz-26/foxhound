//! Native output sizes, for a title profile's `native_output` group
//! (`docs/title-profile-format.md`): the display mode (`output_width` x
//! `output_height`), the scanout reservation for it (`scanout_bytes`), and
//! the scene's scale of the output (`scene_scale`); and for its
//! `interface_canvas` group, the console's 4K mode the interface keeps
//! ([`CANVAS`]). The numbers here are the console's: what a 1440p-tall
//! output is, and how its tiled scanout surfaces lay out.
//!
//! The native-output idea and its sizes come from DexNom's fork
//! (DexNom/VIctory, GPL-3.0-or-later).

use anyhow::Result;
use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};

pub(super) const WIDTH: u32 = 2560;
pub(super) const HEIGHT: u32 = 1440;
/// The 3440x1440 ultrawide output, the same height a step wider.
pub(super) const ULTRAWIDE_WIDTH: u32 = 3440;
/// The 16:10 output (`VICTORY_NATIVE_OUTPUT=1920x1200`): fewer pixels than
/// [`WIDTH`] x [`HEIGHT`], so it stays inside the console profile's budget.
pub(super) const WIDE_1610: (u32, u32) = (1920, 1200);

/// The console's 3840x2160 display mode: the canvas a program made for it
/// lays its interface out on. With a title profile's `interface_canvas`
/// group, a smaller 16:9 output keeps this canvas and the program scales its
/// interface to the output; without it the interface is laid out at the
/// output's size, larger than on the console.
pub(super) const CANVAS: (u32, u32) = (3840, 2160);

/// Whether an output keeps the interface's [`CANVAS`] when the profile can:
/// a 16:9 output smaller than it. (Wider outputs keep their own layout.)
pub(super) fn keeps_canvas(width: u32, height: u32) -> bool {
    u64::from(width) * 9 == u64::from(height) * 16 && width < CANVAS.0
}

/// The extra output sizes `VICTORY_NATIVE_OUTPUT=<w>x<h>` may name.
pub(super) fn named_output(value: &str) -> Option<(u32, u32)> {
    let (w, h) = value.trim().split_once('x')?;
    let size = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    [WIDE_1610].contains(&size).then_some(size)
}

/// The scene's scale of an output wider than [`WIDTH`] when no upscaler draws
/// the scene: whole on both sides of the ultrawide output and inside the
/// [`WIDTH`] x [`HEIGHT`] scene the console profile is built for; the title's
/// own temporal pass scales it up. Drawn at the full ultrawide size without an
/// upscaler, starts ended a few seconds in; with an upscaler the output ran
/// (PR #422, by retroiffy).
pub(super) const WIDE_SCENE_SCALE: f32 = 0.7;

/// The scene drawn for an output `width` x `height` when no upscaler sets
/// it (with one, the upscaler's mode sets the scale instead): 1920x1080 with
/// `render_1080p`; an output wider than [`WIDTH`] at [`WIDE_SCENE_SCALE`], so
/// the scene is kept inside the console profile's budget; otherwise the full
/// output. Returns the scene's size and its scale of the output.
pub(super) fn scene_for(width: u32, height: u32, render_1080p: bool) -> (u32, u32, f32) {
    if render_1080p {
        (1920, 1080, 1920.0 / width as f32)
    } else if width > WIDTH {
        let s = WIDE_SCENE_SCALE;
        ((width as f32 * s).round() as u32, (height as f32 * s).round() as u32, s)
    } else {
        (width, height, 1.0)
    }
}

/// The scanout reservation for a `width` x `height` mode: two 64 KiB-aligned,
/// tiled RGBA8 surfaces, rounded to 2 MiB. `width` need not be a multiple of
/// 64: the tiled layout rounds the pitch up to the 64 KiB block's 128-texel
/// width (3440 lays out as 3456). A surface the layout refuses is an error,
/// not a guess.
pub(super) fn scanout_bytes(width: u32, height: u32) -> Result<u32> {
    Ok(u32::try_from((surface_bytes(width, height)? * 2).next_multiple_of(2 << 20))?)
}

/// The scanout reservation when the interface keeps its [`CANVAS`]: two
/// surfaces of the output and two of the canvas, rounded to 2 MiB (PR #358,
/// by Flyander, adapted from Remorc-e's VIctory-NVIDIA PR #541,
/// GPL-3.0-or-later).
pub(super) fn canvas_scanout_bytes(width: u32, height: u32) -> Result<u32> {
    let both = (surface_bytes(width, height)? + surface_bytes(CANVAS.0, CANVAS.1)?) * 2;
    Ok(u32::try_from(both.next_multiple_of(2 << 20))?)
}

/// One 64 KiB-aligned, tiled RGBA8 surface of `width` x `height`.
fn surface_bytes(width: u32, height: u32) -> Result<u64> {
    let texture = Texture::new(&TextureDesc {
        dimension: Dimension::Tex2d,
        width,
        height,
        depth_or_array: 1,
        mips: 1,
        format: 28,
        samples: 1,
        swizzle: Swizzle::SW_64KB_D_X,
    })
    .map_err(|error| anyhow::anyhow!("scanout layout for a {width}x{height} output: {error:?}"))?;
    Ok(texture.size.next_multiple_of(64 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_and_scale_follow_the_width() {
        assert_eq!(scene_for(WIDTH, HEIGHT, false), (2560, 1440, 1.0));
        assert_eq!(scene_for(WIDTH, HEIGHT, true), (1920, 1080, 0.75));
        assert_eq!(scene_for(ULTRAWIDE_WIDTH, HEIGHT, false), (2408, 1008, WIDE_SCENE_SCALE));
        assert_eq!(scene_for(WIDE_1610.0, WIDE_1610.1, false), (1920, 1200, 1.0));
        let (w, h, scale) = scene_for(ULTRAWIDE_WIDTH, HEIGHT, true);
        assert_eq!((w, h), (1920, 1080));
        assert!((scale - 1920.0 / 3440.0).abs() < 1e-6, "scale {scale}");
    }

    #[test]
    fn a_wide_scene_without_an_upscaler_stays_inside_the_profile_budget() {
        let (w, h, scale) = scene_for(ULTRAWIDE_WIDTH, HEIGHT, false);
        assert!(w <= WIDTH && h <= HEIGHT, "{w}x{h}");
        // Whole on both sides: the scale gives the size exactly.
        assert_eq!(ULTRAWIDE_WIDTH as f32 * scale, w as f32);
        assert_eq!(HEIGHT as f32 * scale, h as f32);
        // The 2560-wide output is not touched.
        assert_eq!(scene_for(WIDTH, HEIGHT, false), (WIDTH, HEIGHT, 1.0));
        // The 16:10 output has fewer pixels than the 1440p budget.
        assert!(WIDE_1610.0 * WIDE_1610.1 <= WIDTH * HEIGHT);
    }

    #[test]
    fn only_known_outputs_are_named() {
        assert_eq!(named_output("1920x1200"), Some(WIDE_1610));
        assert_eq!(named_output(" 1920 x 1200 "), Some(WIDE_1610));
        assert_eq!(named_output("3840x2400"), None);
        assert_eq!(named_output("junk"), None);
    }

    #[test]
    fn scanouts_are_whole_2_mib() {
        for (width, height) in [(WIDTH, HEIGHT), (ULTRAWIDE_WIDTH, HEIGHT), WIDE_1610] {
            let bytes = scanout_bytes(width, height).unwrap();
            assert_eq!(bytes % (2 << 20), 0);
            assert!(u64::from(bytes) >= 2 * u64::from(width) * u64::from(height) * 4);
        }
    }

    #[test]
    fn the_canvas_is_kept_by_smaller_16_by_9_outputs_only() {
        assert!(keeps_canvas(WIDTH, HEIGHT));
        assert!(keeps_canvas(1920, 1080));
        assert!(!keeps_canvas(CANVAS.0, CANVAS.1));
        assert!(!keeps_canvas(ULTRAWIDE_WIDTH, HEIGHT));
        assert!(!keeps_canvas(WIDE_1610.0, WIDE_1610.1));
    }

    #[test]
    fn the_canvas_reservation_holds_both_surfaces() {
        // The size PR #358 measured for a 2560x1440 output beside the 4K canvas.
        assert_eq!(canvas_scanout_bytes(WIDTH, HEIGHT).unwrap(), 0x05e0_0000);
        let alone = u64::from(scanout_bytes(WIDTH, HEIGHT).unwrap()) + u64::from(scanout_bytes(CANVAS.0, CANVAS.1).unwrap());
        assert!(u64::from(canvas_scanout_bytes(WIDTH, HEIGHT).unwrap()) <= alone);
        assert_eq!(canvas_scanout_bytes(WIDTH, HEIGHT).unwrap() % (2 << 20), 0);
    }

    /// With a title profile folder and the executable it is for, named by
    /// `VICTORY_PROFILE_TEST_DIR` and `VICTORY_PROFILE_TEST_EXE` (neither part
    /// of the repository): a 2560x1440 output plans with and without the
    /// interface canvas, and with the canvas `native_output` changes fewer
    /// bytes of the image than at the output's own size (its display mode is
    /// written with the mode the program already has).
    #[test]
    #[ignore = "needs a title profile and its executable"]
    fn a_profile_plans_the_canvas_on_its_image() {
        let (Some(dir), Some(exe)) = (std::env::var_os("VICTORY_PROFILE_TEST_DIR"), std::env::var_os("VICTORY_PROFILE_TEST_EXE")) else {
            eprintln!("skipped: VICTORY_PROFILE_TEST_DIR and VICTORY_PROFILE_TEST_EXE name no profile and executable");
            return;
        };
        use victory_loader::patch_groups::{plan_prepared, write_prepared};
        use victory_profile::Values;
        let dir = std::path::PathBuf::from(dir);
        let bytes = std::fs::read(&exe).unwrap();
        let text = std::fs::read_to_string(dir.join("profile.toml")).unwrap();
        let profile = victory_profile::Profile::parse(&text, &dir, blake3::hash(&bytes).as_bytes()).unwrap();
        assert!(profile.has_group("interface_canvas"), "the profile has no interface_canvas group");
        let image = victory_loader::prepare(&bytes).unwrap();
        // How many bytes of the image `runs` change.
        let changed = |runs: &[(u64, Vec<u8>)]| -> usize {
            let mut copy = victory_loader::prepare(&bytes).unwrap();
            write_prepared(runs, &mut copy);
            image.bytes.iter().zip(&copy.bytes).filter(|(a, b)| a != b).count()
        };
        let scale = Values::default().f32("scene_scale", 1.0);
        let plain = Values::default().u32("output_width", WIDTH).u32("output_height", HEIGHT).u32("scanout_bytes", scanout_bytes(WIDTH, HEIGHT).unwrap());
        let mode = Values::default().u32("output_width", CANVAS.0).u32("output_height", CANVAS.1).u32("scanout_bytes", canvas_scanout_bytes(WIDTH, HEIGHT).unwrap());
        let interface = Values::default().u32("output_width", WIDTH).u32("output_height", HEIGHT);
        let before = plan_prepared(&profile, &[("native_output", &plain), ("scene_scale", &scale)], &image).unwrap();
        let with = plan_prepared(&profile, &[("native_output", &mode), ("interface_canvas", &interface), ("scene_scale", &scale)], &image).unwrap();
        let output_plain = plan_prepared(&profile, &[("native_output", &plain)], &image).unwrap();
        let output_canvas = plan_prepared(&profile, &[("native_output", &mode)], &image).unwrap();
        let interface_only = plan_prepared(&profile, &[("interface_canvas", &interface)], &image).unwrap();
        eprintln!(
            "without the canvas {} runs, with it {}; native_output changes {} bytes at the output's size, {} at the canvas's; interface_canvas {} bytes",
            before.len(),
            with.len(),
            changed(&output_plain),
            changed(&output_canvas),
            changed(&interface_only)
        );
        assert!(changed(&output_canvas) < changed(&output_plain));
    }
}
