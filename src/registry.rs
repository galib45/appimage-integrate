// ============================================================================
// AI-GENERATED CODE
// Model: DeepSeek V4.1 Flash 1214 Free (provider: opencode)
// Tool: OpenCode
// This file was written with AI assistance. Review and test before use.
// ============================================================================
//
// Registry of integrated AppImages, stored as TSV at:
//   $XDG_DATA_HOME/appimage-integrate/registry.tsv
//
// Supports upserting an integration, listing, removing, and validating
// tracked integrations (including detecting a deleted/moved AppImage).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

use crate::integration::{self, IntegrationOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub desktop_id: String,
    pub appimage_file: PathBuf,
    pub desktop_file: PathBuf,
    pub icon_file: Option<PathBuf>,
}

fn internal_dir() -> Result<PathBuf> {
    Ok(integration::xdg_data_home()?.join("appimage-integrate"))
}

fn registry_path() -> Result<PathBuf> {
    Ok(internal_dir()?.join("registry.tsv"))
}

fn apps_dir() -> Result<PathBuf> {
    Ok(integration::xdg_data_home()?.join("applications"))
}

fn icons_dir() -> Result<PathBuf> {
    Ok(internal_dir()?.join("icons"))
}

fn encode_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

fn decode_field(value: &str) -> Result<String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => bail!("invalid escape \\{other} in registry"),
            None => bail!("trailing escape in registry"),
        }
    }
    Ok(out)
}

fn serialize(records: &[Record]) -> String {
    let mut out = String::new();
    for r in records {
        out.push_str(&encode_field(&r.desktop_id));
        out.push('\t');
        out.push_str(&encode_field(&r.appimage_file.to_string_lossy()));
        out.push('\t');
        out.push_str(&encode_field(&r.desktop_file.to_string_lossy()));
        out.push('\t');
        if let Some(icon) = &r.icon_file {
            out.push_str(&encode_field(&icon.to_string_lossy()));
        }
        out.push('\n');
    }
    out
}

pub fn load() -> Result<Vec<Record>> {
    let path = registry_path()?;
    let contents = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
    };

    let mut records = Vec::new();
    for (i, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 4 {
            bail!(
                "malformed registry entry at {}:{} (expected 4 fields)",
                path.display(),
                i + 1
            );
        }
        let icon = if fields[3].is_empty() {
            None
        } else {
            Some(PathBuf::from(decode_field(fields[3])?))
        };
        records.push(Record {
            desktop_id: decode_field(fields[0])?,
            appimage_file: PathBuf::from(decode_field(fields[1])?),
            desktop_file: PathBuf::from(decode_field(fields[2])?),
            icon_file: icon,
        });
    }
    Ok(records)
}

fn save(records: &[Record]) -> Result<()> {
    let path = registry_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    if records.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("failed to remove {}", path.display()));
            }
        }
        return Ok(());
    }
    fs::write(&path, serialize(records))
        .with_context(|| format!("failed to write {}", path.display()))
}

fn update_desktop_database() {
    if let Ok(apps) = apps_dir() {
        let _ = Command::new("update-desktop-database")
            .arg(&apps)
            .status();
    }
}

fn is_managed_desktop(path: &Path) -> bool {
    match apps_dir() {
        Ok(dir) => path.parent() == Some(dir.as_path()),
        Err(_) => false,
    }
}

fn is_managed_icon(path: &Path) -> bool {
    match icons_dir() {
        Ok(dir) => path.parent() == Some(dir.as_path()),
        Err(_) => false,
    }
}

fn remove_managed_file(path: &Path, managed: impl Fn(&Path) -> bool) {
    if managed(path) {
        let _ = fs::remove_file(path);
    }
}

fn remove_record_files(record: &Record) {
    remove_managed_file(&record.desktop_file, is_managed_desktop);
    if let Some(icon) = &record.icon_file {
        remove_managed_file(icon, is_managed_icon);
    }
}

/// Record (or replace) an integration returned by `integration::integrate`.
pub fn add(outcome: &IntegrationOutcome) -> Result<Record> {
    let record = Record {
        desktop_id: outcome.desktop_id.clone(),
        appimage_file: outcome.appimage_file.clone(),
        desktop_file: outcome.desktop_file.clone(),
        icon_file: outcome.icon_file.clone(),
    };

    let mut records = load()?;
    let mut kept = Vec::with_capacity(records.len() + 1);
    for existing in records.drain(..) {
        let same_id = existing.desktop_id == record.desktop_id;
        let same_image = existing.appimage_file == record.appimage_file;
        if same_id || same_image {
            if existing.desktop_file != record.desktop_file {
                remove_managed_file(&existing.desktop_file, is_managed_desktop);
            }
            if existing.icon_file != record.icon_file {
                if let Some(old_icon) = &existing.icon_file {
                    remove_managed_file(old_icon, is_managed_icon);
                }
            }
        } else {
            kept.push(existing);
        }
    }
    kept.push(record.clone());
    save(&kept)?;
    Ok(record)
}

fn record_matches(record: &Record, query: &str) -> bool {
    let query_trimmed = query.strip_suffix(".desktop").unwrap_or(query);
    if record.desktop_id == query || record.desktop_id == query_trimmed {
        return true;
    }
    if record.appimage_file == Path::new(query) {
        return true;
    }
    if let Ok(canonical) = fs::canonicalize(query) {
        if record.appimage_file == canonical {
            return true;
        }
    }
    false
}

/// Remove matching integrations and their managed desktop/icon files.
/// Never touches the AppImage itself.
pub fn remove(query: &str) -> Result<Vec<Record>> {
    let records = load()?;
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for record in records {
        if record_matches(&record, query) {
            remove_record_files(&record);
            removed.push(record);
        } else {
            kept.push(record);
        }
    }
    if removed.is_empty() {
        bail!("no integration found for {query}");
    }
    save(&kept)?;
    update_desktop_database();
    Ok(removed)
}

/// Return reasons this record is broken (empty means valid).
pub fn validate_record(record: &Record) -> Vec<String> {
    let mut reasons = Vec::new();

    match fs::metadata(&record.appimage_file) {
        Ok(meta) if !meta.is_file() => {
            reasons.push(format!(
                "AppImage is not a regular file: {}",
                record.appimage_file.display()
            ));
        }
        Ok(meta) if meta.permissions().mode() & 0o111 == 0 => {
            reasons.push(format!(
                "AppImage is not executable: {}",
                record.appimage_file.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            reasons.push(format!(
                "AppImage is missing: {}",
                record.appimage_file.display()
            ));
        }
        Err(e) => {
            reasons.push(format!(
                "cannot access AppImage {}: {e}",
                record.appimage_file.display()
            ));
        }
    }

    match fs::read_to_string(&record.desktop_file) {
        Ok(contents) => {
            let appimage = record.appimage_file.to_string_lossy();
            let check = integration::check_desktop_appimage(&contents, &appimage);
            if !check.has_exec || !check.exec_matches_appimage {
                reasons.push(format!(
                    "desktop Exec does not launch this AppImage: {}",
                    record.desktop_file.display()
                ));
            }
            if !check.has_tryexec || !check.tryexec_matches_appimage {
                reasons.push(format!(
                    "desktop TryExec does not point to this AppImage: {}",
                    record.desktop_file.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            reasons.push(format!(
                "desktop file is missing: {}",
                record.desktop_file.display()
            ));
        }
        Err(e) => {
            reasons.push(format!(
                "cannot read desktop file {}: {e}",
                record.desktop_file.display()
            ));
        }
    }

    if let Some(icon) = &record.icon_file {
        if !icon.is_file() {
            reasons.push(format!("icon file is missing: {}", icon.display()));
        }
    }

    reasons
}

pub fn list() -> Result<()> {
    let records = load()?;
    if records.is_empty() {
        println!("No integrations.");
        return Ok(());
    }

    let noun = if records.len() == 1 { "integration" } else { "integrations" };
    println!("Tracked {noun} ({}):", records.len());
    for (i, record) in records.iter().enumerate() {
        let reasons = validate_record(record);
        let status = if reasons.is_empty() { "ok" } else { "broken" };
        println!();
        println!("{}. {} [{status}]", i + 1, record.desktop_id);
        println!("   AppImage: {}", record.appimage_file.display());
        println!("   Desktop:  {}", record.desktop_file.display());
        if let Some(icon) = &record.icon_file {
            println!("   Icon:     {}", icon.display());
        }
        if !reasons.is_empty() {
            println!("   Issues:");
            for reason in reasons {
                println!("     - {reason}");
            }
        }
    }
    Ok(())
}

/// Validate tracked integrations; optionally prune broken ones.
/// Returns the number of broken integrations remaining.
pub fn validate(prune: bool) -> Result<usize> {
    let records = load()?;
    let mut broken_count = 0usize;
    let mut pruned = 0usize;
    let mut kept = Vec::new();

    for record in records {
        let reasons = validate_record(&record);
        if reasons.is_empty() {
            println!("ok\t{}\t{}", record.desktop_id, record.appimage_file.display());
            kept.push(record);
        } else {
            println!(
                "broken\t{}\t{}\t{}",
                record.desktop_id,
                record.appimage_file.display(),
                reasons.join("; ")
            );
            if prune {
                remove_record_files(&record);
                pruned += 1;
            } else {
                broken_count += 1;
                kept.push(record);
            }
        }
    }

    if prune {
        save(&kept)?;
        if pruned > 0 {
            update_desktop_database();
        }
        println!("Pruned {pruned} broken integration(s).");
    }

    if broken_count > 0 {
        return Err(anyhow!(
            "{broken_count} integration(s) are broken (use --prune to clean them up)"
        ));
    }
    Ok(broken_count)
}
