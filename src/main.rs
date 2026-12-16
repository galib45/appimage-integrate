use std::{
    fs,
    io::{BufReader, Read, Seek, SeekFrom},
};

use anyhow::Context;
use backhand::{FilesystemReader, InnerNode};
use elf::{ElfStream, endian::AnyEndian};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        anyhow::bail!("need path to appimage");
    }

    let filepath = args[1].clone();
    let mut file =
        fs::File::open(&filepath).with_context(|| format!("failed to open {}", &filepath))?;
    let mut e_ident = [0u8; 16];
    file.read_exact(&mut e_ident)
        .with_context(|| format!("failed to read ELF identification from {}", filepath))?;
    let Some(appimage_magic) = e_ident.get(8..11) else {
        anyhow::bail!("File too short to contain AppImage magic");
    };
    if appimage_magic != [0x41, 0x49, 0x2] {
        anyhow::bail!("Only v2 appimages are supported");
    }
    let elf_file = file.try_clone()?;
    let elf_stream = ElfStream::<AnyEndian, fs::File>::open_stream(elf_file)?;
    let elf_header = elf_stream.ehdr;
    let end_of_header =
        elf_header.e_shoff + elf_header.e_shentsize as u64 * elf_header.e_shnum as u64;
    file.seek(SeekFrom::Start(end_of_header))?;
    // let mut squashfs_magic = [0u8; 4];
    // file.read_exact(&mut squashfs_magic)?;
    // if squashfs_magic != [0x68, 0x73, 0x71, 0x73] {
    //     anyhow::bail!("Invalid squashfs payload");
    // }
    let reader = BufReader::new(file);
    let read_filesystem = FilesystemReader::from_reader(reader)?;
    for node in read_filesystem.files() {
        match &node.inner {
            InnerNode::File(f) => {
                dbg!(f);
            }
            // InnerNode::Symlink(_) => (),
            // InnerNode::Dir(_) => (),
            // InnerNode::CharacterDevice(_) => (),
            // InnerNode::BlockDevice(_) => (),
            // InnerNode::NamedPipe => (),
            // InnerNode::Socket => (),
            _ => {}
        }
    }
    Ok(())
}
