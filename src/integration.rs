// ============================================================================
// AI-GENERATED CODE
// Model: DeepSeek V4.1 Flash 1214 Free (provider: opencode)
// Tool: OpenCode
// This file was written with AI assistance. Review and test before use.
// ============================================================================
//
// Desktop integration helpers for v2 AppImages:
//   * minimal, line-preserving .desktop parsing/rewriting (no desktop-entry crate)
//   * desktop-spec Exec tokenizer with byte spans
//   * wrapper-aware command detection (env prefix, bail on shell -c)
//   * only rewrites when the command is AppRun / bundled executable / app name
//   * rewrites Exec, TryExec, desktop/action Icon, and action Exec entries
//   * resolves icons from /, .DirIcon, hicolor, pixmaps, or generic image names
//   * installs desktop file to XDG_DATA_HOME/applications and icon to
//     XDG_DATA_HOME/appimage-integrate/icons, using absolute Icon=/TryExec=
//
// Usage from main.rs:
//   mod integration;
//   let outcome = integration::integrate(&read_filesystem, Path::new(&appimage_path))?;
//   dbg!(outcome);

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use backhand::{FilesystemReader, InnerNode, Node, SquashfsFileReader};

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Information about the image's executable files, used to verify that an
/// Exec command really belongs to this AppImage before rewriting it.
#[derive(Debug, Clone)]
pub struct AppContext {
    pub appid: String,
    pub image_stem: String,
    exec_names: HashSet<String>,
    exec_paths: HashSet<PathBuf>,
}

impl AppContext {
    pub fn from_filesystem(
        filesystem: &FilesystemReader<'_>,
        appid: impl Into<String>,
        image_stem: impl Into<String>,
    ) -> Self {
        let mut exec_names = HashSet::new();
        let mut exec_paths = HashSet::new();

        for node in filesystem.files() {
            if !matches!(&node.inner, InnerNode::File(_)) {
                continue;
            }
            // node.header.permissions is st_mode; any execute bit counts.
            if node.header.permissions & 0o111 == 0 {
                continue;
            }
            exec_paths.insert(node.fullpath.clone());
            if let Some(name) = node.fullpath.file_name().and_then(OsStr::to_str) {
                exec_names.insert(name.to_string());
            }
        }

        Self {
            appid: appid.into(),
            image_stem: image_stem.into(),
            exec_names,
            exec_paths,
        }
    }

    fn is_app_command(&self, cmd: &str, appimage_path: &str) -> bool {
        if cmd == appimage_path {
            return true;
        }
        if cmd == "AppRun" || cmd == "/AppRun" {
            return true;
        }

        let path = Path::new(cmd);

        if let Some(name) = path.file_name().and_then(OsStr::to_str) {
            if name == self.appid || name == self.image_stem {
                return true;
            }
        }

        if cmd.starts_with('/') {
            match normalize_image_path(path) {
                Some(normalized) => self.exec_paths.contains(&normalized),
                None => false,
            }
        } else if cmd.contains('/') {
            let joined = Path::new("/").join(cmd);
            match normalize_image_path(&joined) {
                Some(normalized) => self.exec_paths.contains(&normalized),
                None => false,
            }
        } else {
            self.exec_names.contains(cmd)
        }
    }
}

#[derive(Debug, Clone)]
pub struct DesktopRewrite {
    pub text: String,
    pub desktop_exec_replaced: bool,
    #[allow(dead_code)]
    pub icon_changed: bool,
    pub skipped: Vec<String>,
}

#[derive(Debug)]
pub struct IntegrationOutcome {
    pub desktop_id: String,
    pub appimage_file: PathBuf,
    pub desktop_file: PathBuf,
    pub icon_file: Option<PathBuf>,
    #[allow(dead_code)]
    pub desktop_entry_in_image: PathBuf,
    #[allow(dead_code)]
    pub desktop_exec_replaced: bool,
    pub skipped: Vec<String>,
    pub database_updated: bool,
}

/// Result of checking whether an installed desktop file points at an AppImage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopCheck {
    pub has_exec: bool,
    pub exec_matches_appimage: bool,
    pub has_tryexec: bool,
    pub tryexec_matches_appimage: bool,
}

/// Inspect the `[Desktop Entry]` group's `Exec` and `TryExec` values and check
/// whether they launch the given absolute AppImage path.
pub fn check_desktop_appimage(contents: &str, appimage_path: &str) -> DesktopCheck {
    let mut section = Section::Other;
    let mut check = DesktopCheck {
        has_exec: false,
        exec_matches_appimage: false,
        has_tryexec: false,
        tryexec_matches_appimage: false,
    };

    for raw in contents.split_inclusive('\n') {
        let (content, _) = split_line(raw);
        if let Some(header) = header_name(content) {
            section = section_from_header(header);
            continue;
        }
        if !matches!(section, Section::DesktopEntry) {
            continue;
        }
        let Some((key, value)) = content.split_once('=') else {
            continue;
        };
        match key {
            "Exec" => {
                check.has_exec = true;
                let value = value.trim();
                let matches = match tokenize(value) {
                    Some(tokens) => tokens.iter().any(|t| t.text == appimage_path),
                    None => value.contains(appimage_path),
                };
                check.exec_matches_appimage = matches;
            }
            "TryExec" => {
                check.has_tryexec = true;
                let value = value.trim();
                let decoded = decode_string(value).unwrap_or_else(|| value.to_string());
                check.tryexec_matches_appimage = decoded == appimage_path;
            }
            _ => {}
        }
    }

    check
}

/// Read `Icon=` (decoded) from the `[Desktop Entry]` group.
pub fn desktop_icon(contents: &str) -> Option<String> {
    let mut section = Section::Other;
    for raw in contents.split_inclusive('\n') {
        let (content, _) = split_line(raw);
        if let Some(header) = header_name(content) {
            section = section_from_header(header);
            continue;
        }
        if matches!(section, Section::DesktopEntry) {
            if let Some((key, value)) = content.split_once('=') {
                if key == "Icon" {
                    let trimmed = value.trim();
                    let decoded = decode_string(trimmed).unwrap_or_else(|| trimmed.to_string());
                    if !decoded.is_empty() {
                        return Some(decoded);
                    }
                }
            }
        }
    }
    None
}

/// Rewrite a desktop file while preserving untouched lines, comments, ordering,
/// and line endings. `icon_path` is the absolute filesystem path of the icon to
/// put in Icon= (desktop and actions); if `None`, Icon= lines are left alone.
pub fn rewrite_desktop(
    contents: &str,
    appimage_path: &str,
    ctx: &AppContext,
    icon_path: Option<&str>,
) -> DesktopRewrite {
    let mut lines: Vec<String> = contents.split_inclusive('\n').map(str::to_owned).collect();
    let mut skipped = Vec::new();
    let mut desktop_exec_replaced = false;
    let mut has_desktop_exec = false;
    let mut has_desktop_section = false;
    let mut action_sections: Vec<String> = Vec::new();
    let mut section = Section::Other;

    for i in 0..lines.len() {
        let (content, ending) = split_line(&lines[i]);
        if let Some(header) = header_name(content) {
            section = section_from_header(header);
            match &section {
                Section::DesktopEntry => has_desktop_section = true,
                Section::Action(name) => {
                    if !action_sections.iter().any(|s| s == name) {
                        action_sections.push(name.clone());
                    }
                }
                Section::Other => {}
            }
            continue;
        }

        let Some((key, value)) = content.split_once('=') else {
            continue;
        };

        match &section {
            Section::DesktopEntry if key == "Exec" => {
                has_desktop_exec = true;
                if value.trim().is_empty() {
                    let new_line = format!("Exec={}{}", quote_arg(appimage_path), ending);
                    lines[i] = new_line;
                    desktop_exec_replaced = true;
                } else {
                    match rewrite_exec_value(value, appimage_path, ctx) {
                        RewriteResult::Rewritten(new_value) => {
                            let new_line = format!("Exec={new_value}{ending}");
                            lines[i] = new_line;
                            desktop_exec_replaced = true;
                        }
                        RewriteResult::Skipped(reason) => {
                            skipped.push(format!("Exec in [Desktop Entry]: {reason}"));
                        }
                    }
                }
            }
            Section::Action(name) if key == "Exec" => {
                if value.trim().is_empty() {
                    skipped.push(format!(
                        "Exec in [Desktop Action {name}]: empty Exec left unchanged"
                    ));
                } else {
                    match rewrite_exec_value(value, appimage_path, ctx) {
                        RewriteResult::Rewritten(new_value) => {
                            let new_line = format!("Exec={new_value}{ending}");
                            lines[i] = new_line;
                        }
                        RewriteResult::Skipped(reason) => {
                            skipped.push(format!("Exec in [Desktop Action {name}]: {reason}"));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !has_desktop_section {
        skipped.push("desktop file has no [Desktop Entry] group".to_string());
        return DesktopRewrite {
            text: contents.to_string(),
            desktop_exec_replaced: false,
            icon_changed: false,
            skipped,
        };
    }

    if !has_desktop_exec {
        set_key_in_section(
            &mut lines,
            "Desktop Entry",
            "Exec",
            &quote_arg(appimage_path),
        );
        desktop_exec_replaced = true;
    }

    // Both gearlever and appimaged point TryExec at the actually launched
    // executable (the AppImage), so the menu only shows the entry when present.
    if desktop_exec_replaced {
        let try_exec = encode_string(appimage_path);
        set_key_in_section(&mut lines, "Desktop Entry", "TryExec", &try_exec);
    }

    let mut icon_changed = false;
    if let Some(icon_path) = icon_path {
        let encoded = encode_string(icon_path);
        remove_localized_icon_keys(&mut lines);
        if set_key_in_section(&mut lines, "Desktop Entry", "Icon", &encoded) {
            icon_changed = true;
        }
        for action in &action_sections {
            let section_name = format!("Desktop Action {action}");
            set_key_in_section(&mut lines, &section_name, "Icon", &encoded);
        }
    }

    DesktopRewrite {
        text: lines.concat(),
        desktop_exec_replaced,
        icon_changed,
        skipped,
    }
}

/// Full integration: find the desktop file in the AppImage, rewrite it, extract
/// and copy its icon next to the integration data, write the desktop file to
/// `$XDG_DATA_HOME/applications`, and refresh the desktop database.
pub fn integrate(
    filesystem: &FilesystemReader<'_>,
    appimage_path: &Path,
) -> Result<IntegrationOutcome> {
    let appimage_abs = std::fs::canonicalize(appimage_path)
        .with_context(|| format!("failed to canonicalize {}", appimage_path.display()))?;
    let appimage_str = appimage_abs
        .to_str()
        .ok_or_else(|| anyhow!("AppImage path is not valid UTF-8"))?
        .to_string();

    let desktop_node = find_desktop_node(filesystem)
        .ok_or_else(|| anyhow!("no .desktop file found in the AppImage"))?;
    let desktop_entry_in_image = desktop_node.fullpath.clone();
    let desktop_id = desktop_entry_in_image
        .file_stem()
        .and_then(OsStr::to_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("desktop file has no valid file name"))?
        .to_string();

    let InnerNode::File(desktop_file) = &desktop_node.inner else {
        bail!("desktop candidate is not a regular file");
    };
    let desktop_bytes = read_file_node(filesystem, desktop_file)
        .with_context(|| format!("failed to read {}", desktop_entry_in_image.display()))?;
    let desktop_text = String::from_utf8(desktop_bytes)
        .with_context(|| format!("{} is not valid UTF-8", desktop_entry_in_image.display()))?;

    let image_stem = appimage_abs
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or(&desktop_id)
        .to_string();
    let ctx = AppContext::from_filesystem(filesystem, desktop_id.clone(), image_stem);

    let data_home = xdg_data_home()?;
    let apps_dir = data_home.join("applications");
    let icons_dir = data_home.join("appimage-integrate").join("icons");
    std::fs::create_dir_all(&apps_dir)
        .with_context(|| format!("failed to create {}", apps_dir.display()))?;

    // Resolve and copy the icon if we can find one.
    let icon_key = desktop_icon(&desktop_text);
    let mut copied_icon: Option<PathBuf> = None;
    if let Some(resolved) = resolve_icon(filesystem, icon_key.as_deref()) {
        let bytes = read_file_node(filesystem, match &resolved.node.inner {
            InnerNode::File(f) => f,
            _ => bail!("resolved icon is not a regular file"),
        })
        .with_context(|| format!("failed to read icon {}", resolved.image_path.display()))?;

        std::fs::create_dir_all(&icons_dir)
            .with_context(|| format!("failed to create {}", icons_dir.display()))?;
        let safe_id = sanitize_desktop_id(&desktop_id);
        let icon_dest = icons_dir.join(format!("{safe_id}.{}", resolved.extension));
        std::fs::write(&icon_dest, &bytes)
            .with_context(|| format!("failed to write {}", icon_dest.display()))?;
        copied_icon = Some(icon_dest);
    }

    let icon_str = copied_icon
        .as_ref()
        .and_then(|p| p.to_str())
        .map(str::to_owned);

    let rewrite = rewrite_desktop(&desktop_text, &appimage_str, &ctx, icon_str.as_deref());

    let safe_id = sanitize_desktop_id(&desktop_id);
    let desktop_dest = apps_dir.join(format!("{safe_id}.desktop"));
    std::fs::write(&desktop_dest, rewrite.text.as_bytes())
        .with_context(|| format!("failed to write {}", desktop_dest.display()))?;

    let database_updated = Command::new("update-desktop-database")
        .arg(&apps_dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    Ok(IntegrationOutcome {
        desktop_id,
        appimage_file: appimage_abs,
        desktop_file: desktop_dest,
        icon_file: copied_icon,
        desktop_entry_in_image,
        desktop_exec_replaced: rewrite.desktop_exec_replaced,
        skipped: rewrite.skipped,
        database_updated,
    })
}

// ---------------------------------------------------------------------------
// Desktop file line/section helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Section {
    Other,
    DesktopEntry,
    Action(String),
}

fn section_from_header(header: &str) -> Section {
    if header == "Desktop Entry" {
        Section::DesktopEntry
    } else if let Some(name) = header.strip_prefix("Desktop Action ") {
        Section::Action(name.to_string())
    } else {
        Section::Other
    }
}

fn split_line(raw: &str) -> (&str, &str) {
    let no_nl = raw.strip_suffix('\n').unwrap_or(raw);
    let content = no_nl.strip_suffix('\r').unwrap_or(no_nl);
    let ending = &raw[content.len()..];
    (content, ending)
}

fn header_name(content: &str) -> Option<&str> {
    let trimmed = content.trim();
    trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
}

fn section_bounds(lines: &[String], section: &str) -> Option<(usize, usize)> {
    let mut start = None;
    for (i, raw) in lines.iter().enumerate() {
        let (content, _) = split_line(raw);
        if let Some(header) = header_name(content) {
            if start.is_some() {
                return Some((start.unwrap(), i));
            }
            if header == section {
                start = Some(i);
            }
        }
    }
    start.map(|s| (s, lines.len()))
}

fn set_key_in_section(lines: &mut Vec<String>, section: &str, key: &str, value: &str) -> bool {
    let Some((start, end)) = section_bounds(lines, section) else {
        return false;
    };

    let mut found_idx = None;
    let mut new_line = None;
    for i in (start + 1)..end {
        let (content, ending) = split_line(&lines[i]);
        if let Some((k, _)) = content.split_once('=') {
            if k == key {
                found_idx = Some(i);
                new_line = Some(format!("{key}={value}{ending}"));
                break;
            }
        }
    }

    if let (Some(i), Some(line)) = (found_idx, new_line) {
        lines[i] = line;
        return true;
    }

    // Insert directly after the group header.
    let header = lines[start].clone();
    let (content, ending) = split_line(&header);
    let (ending_owned, need_fix_header) = if ending.is_empty() {
        ("\n".to_string(), true)
    } else {
        (ending.to_string(), false)
    };
    if need_fix_header {
        lines[start] = format!("{content}{ending_owned}");
    }
    lines.insert(start + 1, format!("{key}={value}{ending_owned}"));
    true
}

fn remove_localized_icon_keys(lines: &mut Vec<String>) {
    let mut section = Section::Other;
    let mut i = 0;
    while i < lines.len() {
        let remove = {
            let (content, _) = split_line(&lines[i]);
            if let Some(header) = header_name(content) {
                section = section_from_header(header);
                false
            } else if matches!(section, Section::DesktopEntry) {
                content
                    .split_once('=')
                    .is_some_and(|(k, _)| k.starts_with("Icon[") && k.ends_with(']'))
            } else {
                false
            }
        };
        if remove {
            lines.remove(i);
        } else {
            i += 1;
        }
    }
}

fn find_desktop_node<'a, 'b>(
    filesystem: &'a FilesystemReader<'b>,
) -> Option<&'a Node<SquashfsFileReader>> {
    let mut best: Option<(u32, &Node<SquashfsFileReader>)> = None;

    for node in filesystem.files() {
        if !matches!(&node.inner, InnerNode::File(_)) {
            continue;
        }
        if node.fullpath.extension() != Some(OsStr::new("desktop")) {
            continue;
        }

        let parent = node.fullpath.parent().unwrap_or(Path::new("/"));
        let score = if parent == Path::new("/") {
            1000
        } else if parent == Path::new("/usr/share/applications") {
            800
        } else if parent == Path::new("/usr/local/share/applications") {
            700
        } else if parent.ends_with("share/applications") {
            600
        } else {
            100
        };

        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, node));
        }
    }

    best.map(|(_, node)| node)
}

// ---------------------------------------------------------------------------
// Exec tokenizer, wrapper peeling, and safe command replacement
// ---------------------------------------------------------------------------

struct Token {
    text: String,
    start: usize,
    end: usize,
}

enum RewriteResult {
    Rewritten(String),
    Skipped(&'static str),
}

/// Tokenize according to desktop-entry Exec quoting rules. Returns None for
/// malformed input or unsupported escapes so callers leave the line untouched.
fn tokenize(exec: &str) -> Option<Vec<Token>> {
    let bytes = exec.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let start = i;
        let mut chunk = i;
        let mut text = String::new();
        let mut quoted = false;

        while i < bytes.len() {
            match bytes[i] {
                b' ' | b'\t' if !quoted => break,
                b'"' => {
                    text.push_str(&exec[chunk..i]);
                    quoted = !quoted;
                    i += 1;
                    chunk = i;
                }
                b'\\' => {
                    text.push_str(&exec[chunk..i]);
                    let esc = *bytes.get(i + 1)?;
                    match esc {
                        b'"' | b'`' | b'$' | b'\\' => text.push(esc as char),
                        _ => return None,
                    }
                    i += 2;
                    chunk = i;
                }
                _ => i += 1,
            }
        }

        if quoted {
            return None;
        }
        text.push_str(&exec[chunk..i]);
        tokens.push(Token {
            text,
            start,
            end: i,
        });
    }

    Some(tokens)
}

/// Find the token index of the actual program, peeling leading `env` and its
/// options/assignments. Shell wrappers are refused (opaque script string).
fn command_token(tokens: &[Token]) -> Option<usize> {
    let mut i = 0;

    loop {
        let cmd = &tokens.get(i)?.text;
        let base = Path::new(cmd).file_name()?.to_str()?;

        match base {
            "env" => {
                i += 1;
                loop {
                    let t = tokens.get(i)?.text.as_str();
                    match t {
                        "--" => {
                            i += 1;
                            break;
                        }
                        "-u" | "--unset" | "-C" | "--chdir" | "--argv0" => {
                            if i + 2 > tokens.len() {
                                return None;
                            }
                            i += 2;
                        }
                        "-i" | "--ignore-environment" | "-0" | "--null" | "-v" | "--debug" => {
                            i += 1;
                        }
                        _ if t.starts_with('-') => return None,
                        _ if t.contains('=') && !t.starts_with('=') => i += 1,
                        _ => break,
                    }
                }
            }
            "sh" | "bash" | "dash" | "zsh" | "ksh" => return None,
            _ => return Some(i),
        }
    }
}

fn rewrite_exec_value(exec: &str, appimage_path: &str, ctx: &AppContext) -> RewriteResult {
    let Some(tokens) = tokenize(exec) else {
        return RewriteResult::Skipped("malformed Exec value");
    };
    let Some(cmd_idx) = command_token(&tokens) else {
        return RewriteResult::Skipped("unsupported wrapper or no command token");
    };
    let token = &tokens[cmd_idx];

    if !ctx.is_app_command(&token.text, appimage_path) {
        return RewriteResult::Skipped("command is not the AppImage app");
    }

    let replacement = quote_arg(appimage_path);
    let mut out = String::with_capacity(exec.len());
    out.push_str(&exec[..token.start]);
    out.push_str(&replacement);
    out.push_str(&exec[token.end..]);
    RewriteResult::Rewritten(out)
}

/// Quote an argument for Exec= per the desktop spec (double quotes and
/// escaping of `"`, backtick, `$`, and backslash) only when needed.
fn quote_arg(value: &str) -> String {
    let needs_quotes = value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '`' | '$' | '\\'));

    if !needs_quotes {
        return value.to_string();
    }

    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Desktop string value escaping
// ---------------------------------------------------------------------------

fn decode_string(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            's' => out.push(' '),
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '\\' => out.push('\\'),
            _ => return None,
        }
    }
    Some(out)
}

fn encode_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (i, c) in input.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' ' if i == 0 => out.push_str("\\s"),
            _ => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// SquashFS node / icon resolution
// ---------------------------------------------------------------------------

struct ResolvedIcon<'a> {
    image_path: PathBuf,
    node: &'a Node<SquashfsFileReader>,
    extension: String,
}

fn read_file_node(
    filesystem: &FilesystemReader<'_>,
    file: &SquashfsFileReader,
) -> Result<Vec<u8>> {
    let mut reader = filesystem.file(file).reader_checked()?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn find_node_by_path<'a, 'b>(
    filesystem: &'a FilesystemReader<'b>,
    path: &Path,
) -> Option<&'a Node<SquashfsFileReader>> {
    filesystem.files().find(|node| node.fullpath == path)
}

fn normalize_image_path(path: &Path) -> Option<PathBuf> {
    let mut parts: Vec<&OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(part) => parts.push(part),
            Component::Prefix(_) => return None,
        }
    }
    let mut out = PathBuf::from("/");
    for part in parts {
        out.push(part);
    }
    Some(out)
}

fn resolve_node<'a, 'b>(
    filesystem: &'a FilesystemReader<'b>,
    path: &Path,
) -> Option<&'a Node<SquashfsFileReader>> {
    let mut current = normalize_image_path(path)?;

    for _ in 0..8 {
        let node = find_node_by_path(filesystem, &current)?;
        match &node.inner {
            InnerNode::Symlink(symlink) => {
                let target = &symlink.link;
                let joined = if target.is_absolute() {
                    target.clone()
                } else {
                    current
                        .parent()
                        .unwrap_or(Path::new("/"))
                        .join(target)
                };
                current = normalize_image_path(&joined)?;
            }
            _ => return Some(node),
        }
    }
    None
}

fn looks_like_image(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\x89PNG")
        || bytes.starts_with(b"/* XPM")
        || bytes.starts_with(b"<svg")
        || bytes.starts_with(b"<?xml")
    {
        return true;
    }
    let trimmed = bytes
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .collect::<Vec<u8>>();
    trimmed.starts_with(b"<svg") || trimmed.starts_with(b"<?xml")
}

fn extension_from_path_or_bytes(path: &Path, bytes: &[u8]) -> String {
    if let Some(ext) = path.extension().and_then(OsStr::to_str) {
        let lower = ext.to_ascii_lowercase();
        if matches!(lower.as_str(), "png" | "svg" | "xpm") {
            return lower;
        }
    }
    if bytes.starts_with(b"\x89PNG") {
        "png".to_string()
    } else if bytes.starts_with(b"/* XPM") {
        "xpm".to_string()
    } else if looks_like_image(bytes) {
        "svg".to_string()
    } else {
        "png".to_string()
    }
}

fn resolve_dir_icon<'a, 'b>(
    filesystem: &'a FilesystemReader<'b>,
) -> Option<ResolvedIcon<'a>> {
    let node = resolve_node(filesystem, Path::new("/.DirIcon"))?;
    let InnerNode::File(file) = &node.inner else {
        return None;
    };
    let bytes = read_file_node(filesystem, file).ok()?;

    if looks_like_image(&bytes) {
        let extension = extension_from_path_or_bytes(&node.fullpath, &bytes);
        return Some(ResolvedIcon {
            image_path: node.fullpath.clone(),
            node,
            extension,
        });
    }

    // Some AppImages use a text .DirIcon containing a path to the real icon.
    let text = std::str::from_utf8(&bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let candidate = if text.starts_with('/') {
        PathBuf::from(text)
    } else {
        Path::new("/").join(text)
    };
    let target = resolve_node(filesystem, &candidate)?;
    let InnerNode::File(target_file) = &target.inner else {
        return None;
    };
    let target_bytes = read_file_node(filesystem, target_file).ok()?;
    if !looks_like_image(&target_bytes) {
        return None;
    }
    let extension = extension_from_path_or_bytes(&target.fullpath, &target_bytes);
    Some(ResolvedIcon {
        image_path: target.fullpath.clone(),
        node: target,
        extension,
    })
}

fn icon_name_matches(stem: &str, icon_stem: &str) -> Option<u32> {
    if stem == icon_stem {
        Some(5000)
    } else if stem.eq_ignore_ascii_case(icon_stem) {
        Some(0)
    } else {
        None
    }
}

fn icon_score(path: &Path, icon_stem: &str) -> Option<u32> {
    let ext = path
        .extension()
        .and_then(OsStr::to_str)?
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "svg" | "xpm") {
        return None;
    }
    let file_stem = path.file_stem().and_then(OsStr::to_str)?;
    let mut score = icon_name_matches(file_stem, icon_stem)?;

    let parent = path.parent().unwrap_or(Path::new("/"));
    if parent == Path::new("/") {
        score += 900;
    } else if path.starts_with("/usr/share/icons/hicolor") {
        score += 800;
    } else if path.starts_with("/usr/share/icons") {
        score += 750;
    } else if path.starts_with("/usr/share/pixmaps") {
        score += 700;
    } else {
        score += 400;
    }

    // Prefer scalable, otherwise larger size directories.
    for component in path.components() {
        if let Component::Normal(part) = component {
            let part = part.to_string_lossy();
            if part == "scalable" {
                score += 100_000;
            } else if let Some((w, _h)) = part.split_once('x') {
                if let Ok(size) = w.parse::<u32>() {
                    score += size;
                }
            }
        }
    }

    score += match ext.as_str() {
        "svg" => 30,
        "png" => 20,
        "xpm" => 10,
        _ => 0,
    };

    Some(score)
}

fn resolve_icon<'a, 'b>(
    filesystem: &'a FilesystemReader<'b>,
    icon_key: Option<&str>,
) -> Option<ResolvedIcon<'a>> {
    let icon = icon_key.map(str::trim).filter(|s| !s.is_empty());

    // 1. Explicit absolute (or relative-with-slash) path inside the image.
    if let Some(icon) = icon {
        let icon = decode_string(icon).unwrap_or_else(|| icon.to_string());
        if icon.starts_with('/') {
            if let Some(node) = resolve_node(filesystem, Path::new(&icon)) {
                if let InnerNode::File(file) = &node.inner {
                    let bytes = read_file_node(filesystem, file).unwrap_or_default();
                    let extension = extension_from_path_or_bytes(&node.fullpath, &bytes);
                    return Some(ResolvedIcon {
                        image_path: node.fullpath.clone(),
                        node,
                        extension,
                    });
                }
            }
        } else if icon.contains('/') {
            let candidate = Path::new("/").join(&icon);
            if let Some(node) = resolve_node(filesystem, &candidate) {
                if let InnerNode::File(file) = &node.inner {
                    let bytes = read_file_node(filesystem, file).unwrap_or_default();
                    let extension = extension_from_path_or_bytes(&node.fullpath, &bytes);
                    return Some(ResolvedIcon {
                        image_path: node.fullpath.clone(),
                        node,
                        extension,
                    });
                }
            }
        }
    }

    // 2. Standard AppImage .DirIcon.
    if let Some(resolved) = resolve_dir_icon(filesystem) {
        return Some(resolved);
    }

    // 3. Named icon search.
    let icon = icon?;
    let icon = decode_string(icon).unwrap_or_else(|| icon.to_string());
    let mut name = Path::new(&icon)
        .file_name()
        .and_then(OsStr::to_str)?
        .to_string();
    for suffix in [".png", ".svg", ".xpm"] {
        if name.to_ascii_lowercase().ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    if name.is_empty() {
        return None;
    }

    let mut best: Option<(u32, &Node<SquashfsFileReader>, String)> = None;
    for node in filesystem.files() {
        if !matches!(&node.inner, InnerNode::File(_)) {
            continue;
        }
        let Some(score) = icon_score(&node.fullpath, &name) else {
            continue;
        };
        let Some(ext) = node.fullpath.extension().and_then(OsStr::to_str) else {
            continue;
        };
        let ext = ext.to_ascii_lowercase();
        if best
            .as_ref()
            .is_none_or(|(best_score, _, _)| score > *best_score)
        {
            best = Some((score, node, ext));
        }
    }

    best.map(|(_, node, extension)| ResolvedIcon {
        image_path: node.fullpath.clone(),
        node,
        extension,
    })
}

// ---------------------------------------------------------------------------
// XDG paths / small utilities
// ---------------------------------------------------------------------------

pub fn xdg_data_home() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os("XDG_DATA_HOME") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Ok(path);
        }
    }
    let home = std::env::var_os("HOME")
        .ok_or_else(|| anyhow!("HOME is not set and XDG_DATA_HOME is unset or relative"))?;
    let mut path = PathBuf::from(home);
    path.push(".local/share");
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .context("failed to make XDG data path absolute")
    }
}

fn sanitize_desktop_id(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.starts_with('.') {
        out.remove(0);
    }
    if out.is_empty() {
        "app".to_string()
    } else {
        out
    }
}
