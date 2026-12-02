mod pattern;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use pattern::{DIRECTORY, FILE, Pattern};

const TIMEOUT: Duration = Duration::from_secs(120);

pub(super) fn calculate(workspace: &str, arguments: &[String]) -> Result<String, String> {
    calculate_with_timeout(workspace, arguments, TIMEOUT)
}

fn calculate_with_timeout(
    workspace: &str,
    arguments: &[String],
    timeout: Duration,
) -> Result<String, String> {
    let workspace = Path::new(workspace)
        .canonicalize()
        .map_err(|error| format!("hashFiles: resolving workspace: {error}"))?;
    let (follow_links, arguments) = match arguments.first() {
        Some(option) if option.starts_with("--") => {
            if !option.eq_ignore_ascii_case("--follow-symbolic-links") {
                return Err(format!("hashFiles: invalid glob option '{option}'"));
            }
            (true, &arguments[1..])
        }
        _ => (false, arguments),
    };
    let mut patterns = Vec::new();
    for line in arguments.iter().flat_map(|argument| argument.split('\n')) {
        let line = pattern::trim(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let pattern = Pattern::parse(line, &workspace)?;
        let implicit = pattern.descendants();
        patterns.push(pattern);
        patterns.extend(implicit);
    }
    let roots = search_roots(&patterns);
    let mut walker = Walker {
        workspace: &workspace,
        patterns: &patterns,
        follow_links,
        started: Instant::now(),
        timeout,
        result: Sha256::new(),
        count: 0,
    };
    for root in roots {
        match fs::symlink_metadata(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "hashFiles: inspecting '{}': {error}",
                    root.display()
                ));
            }
            Ok(_) => walker.visit(&root, &mut Vec::new())?,
        }
    }
    if walker.count == 0 {
        Ok(String::new())
    } else {
        Ok(format!("{:x}", walker.result.finalize()))
    }
}

fn search_roots(patterns: &[Pattern]) -> Vec<PathBuf> {
    let candidates: Vec<_> = patterns
        .iter()
        .filter(|pattern| !pattern.negative)
        .map(|pattern| &pattern.root)
        .collect();
    let mut roots: Vec<PathBuf> = Vec::new();
    for candidate in &candidates {
        if roots.iter().any(|root| pattern::path_eq(root, candidate)) {
            continue;
        }
        if candidates.iter().any(|parent| {
            !pattern::path_eq(parent, candidate) && pattern::is_under(candidate, parent)
        }) {
            continue;
        }
        roots.push((*candidate).clone());
    }
    roots
}

struct Walker<'a> {
    workspace: &'a Path,
    patterns: &'a [Pattern],
    follow_links: bool,
    started: Instant,
    timeout: Duration,
    result: Sha256,
    count: usize,
}

impl Walker<'_> {
    fn check_timeout(&self) -> Result<(), String> {
        if self.started.elapsed() >= self.timeout {
            return Err("hashFiles: hashing exceeded 120 seconds".into());
        }
        Ok(())
    }

    fn visit(&mut self, path: &Path, ancestors: &mut Vec<PathBuf>) -> Result<(), String> {
        self.check_timeout()?;
        let mut matched = 0;
        let mut partial = false;
        for pattern in self.patterns {
            let (full, prefix) = pattern.matches(path);
            if full {
                let kind = if pattern.directory_only {
                    DIRECTORY
                } else {
                    FILE | DIRECTORY
                };
                if pattern.negative {
                    matched &= !kind;
                } else {
                    matched |= kind;
                }
            }
            partial |= !pattern.negative && prefix;
        }
        if matched == 0 && !partial {
            return Ok(());
        }
        let metadata = if self.follow_links {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        };
        let metadata = match metadata {
            Ok(metadata) => metadata,
            Err(error) if self.follow_links && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(error) => {
                return Err(format!(
                    "hashFiles: inspecting '{}': {error}",
                    path.display()
                ));
            }
        };
        if metadata.is_dir() {
            if matched & DIRECTORY == 0 && !partial {
                return Ok(());
            }
            if self.follow_links {
                let real = path.canonicalize().map_err(|error| {
                    format!("hashFiles: resolving '{}': {error}", path.display())
                })?;
                if ancestors.contains(&real) {
                    return Ok(());
                }
                ancestors.push(real);
            }
            let mut children = fs::read_dir(path)
                .map_err(|error| format!("hashFiles: listing '{}': {error}", path.display()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("hashFiles: listing '{}': {error}", path.display()))?;
            // Node converts filenames to UTF-8 after the filesystem sorts raw names.
            children.sort_by_key(|entry| entry.file_name());
            for child in children {
                let name = child.file_name();
                let path = path.join(name.to_string_lossy().as_ref());
                self.visit(&path, ancestors)?;
            }
            if self.follow_links {
                ancestors.pop();
            }
        } else if matched & FILE != 0 && path != self.workspace && path.starts_with(self.workspace)
        {
            // The reference checks the lexical workspace path, then follows a
            // matched file link. Directory links are traversed only with the option.
            let target = fs::metadata(path)
                .map_err(|error| format!("hashFiles: inspecting '{}': {error}", path.display()))?;
            if !target.is_dir() {
                self.hash_file(path)?;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn wait_readable(&self, file: &fs::File) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        loop {
            self.check_timeout()?;
            let remaining = self.timeout.saturating_sub(self.started.elapsed());
            let milliseconds = (remaining.as_millis() + 1).min(i32::MAX as u128) as i32;
            let mut descriptor = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // The file owns this descriptor for the entire poll call.
            let result = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
            if result > 0 {
                if descriptor.revents & libc::POLLNVAL != 0 {
                    return Err("hashFiles: invalid file descriptor".into());
                }
                return Ok(());
            }
            if result < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::Interrupted {
                    return Err(format!("hashFiles: waiting for file data: {error}"));
                }
            }
        }
    }

    fn hash_file(&mut self, path: &Path) -> Result<(), String> {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut file = options
            .open(path)
            .map_err(|error| format!("hashFiles: reading '{}': {error}", path.display()))?;
        #[cfg(unix)]
        let pipe = {
            use std::os::unix::fs::FileTypeExt;
            file.metadata()
                .map_err(|error| format!("hashFiles: inspecting '{}': {error}", path.display()))?
                .file_type()
                .is_fifo()
        };
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            self.check_timeout()?;
            #[cfg(unix)]
            if pipe {
                self.wait_readable(&file)?;
            }
            let size = match file.read(&mut buffer) {
                Ok(size) => size,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                #[cfg(unix)]
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.wait_readable(&file)?;
                    continue;
                }
                Err(error) => {
                    return Err(format!("hashFiles: reading '{}': {error}", path.display()));
                }
            };
            if size == 0 {
                break;
            }
            digest.update(&buffer[..size]);
        }
        self.result.update(digest.finalize());
        self.count += 1;
        Ok(())
    }
}

#[cfg(test)]
#[path = "hash_files_test.rs"]
mod hash_files_test;
