//! `filament-wallpapers render`: wallpapers from presets and recipe files
//! without opening a window, as the original Python generator made them.

use std::path::PathBuf;
use wallpaper_core::{Palette, Recipe, SIZES, parse_size, save_png};

pub const HELP: &str = "\
filament-wallpapers: wallpapers drawn in Filament's Braille dot field

Usage:
  filament-wallpapers                    Open the window
  filament-wallpapers render [options]   Render wallpapers without a window
  filament-wallpapers presets            List the presets
  filament-wallpapers -h | --help
  filament-wallpapers -V | --version

Options for `render` (each repeatable):
  --preset NAME     A preset (default: every preset, unless --recipe is given)
  --recipe FILE     A recipe saved from the window (.toml)
  --random SEED     A random wallpaper, as the window's Shuffle makes them
  --size WxH        Size to render (default: 3840x2160, 2560x1440, 1920x1080,
                    2560x1600 and 3440x1440)
  --palette NAME    Draw in a stock palette instead of the recipe's own
  --out DIR         Folder to write to (default: the current folder)

Files are named filament-<name>-<W>x<H>.png.

Settings: $XDG_CONFIG_HOME/filamentwallpapers/config.toml
";

/// The sizes `render` makes when none is given: the original generator's.
const DEFAULT_SIZES: usize = 5;

/// `name` as a file-name word: lower case, runs of anything else as `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "wallpaper".to_string()
    } else {
        out
    }
}

pub fn file_name(recipe: &Recipe, w: u32, h: u32) -> String {
    format!("filament-{}-{w}x{h}.png", slug(&recipe.name))
}

pub fn list_presets() {
    for r in Recipe::presets() {
        println!(
            "{:<10} {}",
            slug(&r.name),
            if r.background.effect == wallpaper_core::Background::None {
                r.foreground.effect.summary().to_string()
            } else {
                format!(
                    "{}; over {}",
                    r.foreground.effect.summary(),
                    r.background.effect.label().to_lowercase()
                )
            }
        );
    }
}

pub fn render(args: &[String]) -> anyhow::Result<()> {
    let mut recipes: Vec<Recipe> = Vec::new();
    let mut sizes: Vec<(u32, u32)> = Vec::new();
    let mut palette: Option<Palette> = None;
    let mut out = PathBuf::from(".");
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| {
            args.next()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--preset" => {
                let name = value("--preset")?;
                let recipe = Recipe::presets()
                    .into_iter()
                    .find(|r| slug(&r.name) == slug(&name))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no preset {name:?}; `filament-wallpapers presets` lists them"
                        )
                    })?;
                recipes.push(recipe);
            }
            "--recipe" => recipes.push(Recipe::load(&PathBuf::from(value("--recipe")?))?),
            "--random" => {
                let seed = value("--random")?;
                let seed: u64 = seed
                    .parse()
                    .map_err(|_| anyhow::anyhow!("--random needs a number, not {seed:?}"))?;
                recipes.push(Recipe::random(seed));
            }
            "--size" => {
                let size = value("--size")?;
                sizes.push(
                    parse_size(&size)
                        .ok_or_else(|| anyhow::anyhow!("--size needs WxH, not {size:?}"))?,
                );
            }
            "--palette" => {
                let name = value("--palette")?;
                palette = Some(Palette::stock_named(&name).ok_or_else(|| {
                    let names: Vec<String> = Palette::stock().into_iter().map(|p| p.name).collect();
                    anyhow::anyhow!("no palette {name:?}; the palettes are {}", names.join(", "))
                })?);
            }
            "--out" => out = PathBuf::from(value("--out")?),
            other => anyhow::bail!("`render` has no option {other:?}; see --help"),
        }
    }
    if recipes.is_empty() {
        recipes = Recipe::presets();
    }
    if sizes.is_empty() {
        sizes = SIZES[..DEFAULT_SIZES]
            .iter()
            .map(|&(_, w, h)| (w, h))
            .collect();
    }
    std::fs::create_dir_all(&out)?;
    for mut recipe in recipes {
        if let Some(p) = &palette {
            recipe.palette = p.clone();
        }
        for &(w, h) in &sizes {
            let path = out.join(file_name(&recipe, w, h));
            save_png(&recipe, w, h, &path)?;
            println!("{}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_make_tidy_file_names() {
        assert_eq!(slug("Helix"), "helix");
        assert_eq!(slug("Helix over Drift"), "helix-over-drift");
        assert_eq!(slug("  Ünïcode / slashes!! "), "ünïcode-slashes");
        assert_eq!(slug("///"), "wallpaper");
        let recipe = Recipe::preset("ripple").unwrap();
        assert_eq!(
            file_name(&recipe, 1920, 1200),
            "filament-ripple-1920x1200.png"
        );
    }

    #[test]
    fn renders_presets_and_recipes_to_a_folder() {
        let dir =
            std::env::temp_dir().join(format!("filamentwallpapers-cli-{}", std::process::id()));
        let recipe_path = dir.join("mine.toml");
        std::fs::create_dir_all(&dir).unwrap();
        let mut mine = Recipe::preset("nova").unwrap();
        mine.name = "My Nova".to_string();
        mine.save(&recipe_path).unwrap();
        let args: Vec<String> = [
            "--preset",
            "splash",
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--size",
            "320x200",
            "--palette",
            "glacier",
            "--out",
            dir.to_str().unwrap(),
        ]
        .map(String::from)
        .to_vec();
        render(&args).unwrap();
        for name in [
            "filament-splash-320x200.png",
            "filament-my-nova-320x200.png",
        ] {
            let img = image::open(dir.join(name)).unwrap();
            assert_eq!((img.width(), img.height()), (320, 200));
        }
        assert!(render(&["--preset".to_string(), "teapot".to_string()]).is_err());
        assert!(render(&["--size".to_string(), "big".to_string()]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
