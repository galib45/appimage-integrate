use std::{
    fs,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, bail};
use backhand::FilesystemReader;
use elf::{ElfStream, endian::AnyEndian};

mod integration;
mod registry;

macro_rules! context {
    ($expr:expr, $($arg:tt)*) => {
        $expr.with_context(|| {
            format!("{}:{}: {}", file!(), line!(), format!($($arg)*))
        })
    };

    ($expr:expr) => {
        $expr.with_context(|| format!("{}:{}", file!(), line!()))
    };
}

fn usage() -> &'static str {
    "Usage:
  appimage-integrate add <AppImage>        Integrate an AppImage
  appimage-integrate <AppImage>            Alias for `add`
  appimage-integrate remove <ID|AppImage>  Remove an integration
  appimage-integrate list                  List tracked integrations
  appimage-integrate validate [--prune]    Validate tracked integrations
                                           (--prune removes broken ones)"
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        bail!("missing arguments\n{}", usage());
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        "add" => {
            if args.len() != 2 {
                bail!("usage: appimage-integrate add <AppImage>");
            }
            integrate_appimage(&args[1])
        }
        "remove" | "rm" => {
            if args.len() != 2 {
                bail!("usage: appimage-integrate remove <ID|AppImage>");
            }
            let removed = registry::remove(&args[1])?;
            for record in &removed {
                println!("Removed integration {}", record.desktop_id);
                println!("  AppImage: {}", record.appimage_file.display());
                println!("  Desktop:  {}", record.desktop_file.display());
                if let Some(icon) = &record.icon_file {
                    println!("  Icon:     {}", icon.display());
                }
            }
            Ok(())
        }
        "list" | "ls" => {
            if args.len() != 1 {
                bail!("usage: appimage-integrate list");
            }
            registry::list()
        }
        "validate" | "check" => {
            let prune = match args.get(1).map(String::as_str) {
                None => false,
                Some("--prune") if args.len() == 2 => true,
                Some(other) => bail!("unknown validate option: {other}\n{}", usage()),
            };
            registry::validate(prune)?;
            Ok(())
        }
        option if option.starts_with('-') => {
            bail!("unknown option: {option}\n{}", usage())
        }
        appimage => {
            if args.len() != 1 {
                bail!("usage: appimage-integrate <AppImage>\n{}", usage());
            }
            integrate_appimage(appimage)
        }
    }
}

fn integrate_appimage(appimage_path: &str) -> anyhow::Result<()> {
    let mut file =
        fs::File::open(appimage_path).with_context(|| format!("failed to open {appimage_path}"))?;
    let mut e_ident = [0u8; 16];
    file.read_exact(&mut e_ident)
        .with_context(|| format!("failed to read ELF identification from {appimage_path}"))?;
    let Some(appimage_magic) = e_ident.get(8..11) else {
        bail!("File too short to contain AppImage magic");
    };
    if appimage_magic != [0x41, 0x49, 0x2] {
        bail!("Only v2 appimages are supported");
    }
    let elf_file = file.try_clone()?;
    let elf_stream = ElfStream::<AnyEndian, fs::File>::open_stream(elf_file)?;
    let elf_header = elf_stream.ehdr;
    let end_of_header =
        elf_header.e_shoff + elf_header.e_shentsize as u64 * elf_header.e_shnum as u64;
    context!(file.seek(SeekFrom::Start(end_of_header)))?;

    let mut squashfs_magic = [0u8; 4];
    file.read_exact(&mut squashfs_magic)?;
    if squashfs_magic != [0x68, 0x73, 0x71, 0x73] {
        bail!("Invalid squashfs payload");
    }

    let reader = BufReader::new(file);
    let read_filesystem = context!(
        FilesystemReader::from_reader_with_offset(reader, end_of_header),
        "Failed to get filesystem reader"
    )?;

    let outcome = integration::integrate(&read_filesystem, Path::new(appimage_path))?;
    registry::add(&outcome)?;

    println!("Integrated {}", outcome.desktop_id);
    println!("  AppImage: {}", outcome.appimage_file.display());
    println!("  Desktop:  {}", outcome.desktop_file.display());
    if let Some(icon) = &outcome.icon_file {
        println!("  Icon:     {}", icon.display());
    }
    println!(
        "  Desktop database updated: {}",
        if outcome.database_updated {
            "yes"
        } else {
            "no"
        }
    );
    for note in &outcome.skipped {
        println!("  Skipped:  {note}");
    }

    Ok(())
}
