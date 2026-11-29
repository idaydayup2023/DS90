use std::io::{BufWriter, Read, Write};
use std::net::ToSocketAddrs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use suppaftp::list::File as RemoteFile;
use suppaftp::types::FileType as TransferFileType;
use suppaftp::{FtpError, FtpStream};

use super::{FileEntry, Storage, hash_reader, validate_relative_path};

#[derive(Debug, Clone)]
pub struct FtpStorage {
    host: String,
    port: u16,
    username: String,
    password_env: String,
    root: String,
    timeout: Duration,
    /// Control-connection attempts through this handle (shared across clones;
    /// counted in `connect()`, read via `connect_count()`).
    connects: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl FtpStorage {
    pub fn new(
        host: String,
        port: u16,
        username: String,
        password_env: String,
        root: String,
        timeout_seconds: u64,
        allow_plaintext: bool,
    ) -> Result<Self> {
        if host.trim().is_empty() || username.trim().is_empty() || password_env.trim().is_empty() {
            bail!("FTP host, resolved username, and password environment variable are required");
        }
        if root.contains('\0') || root.contains('\\') {
            bail!("FTP root contains an invalid separator or NUL");
        }
        if timeout_seconds == 0 {
            bail!("FTP timeout must be positive");
        }
        if !allow_plaintext {
            bail!(
                "plaintext FTP is disabled; explicitly allow it only on a trusted isolated network"
            );
        }
        let root = if root.trim().is_empty() || root == "/" {
            "/".to_owned()
        } else {
            let relative_root = root.trim_matches('/');
            validate_relative_path(relative_root).context("FTP root is unsafe")?;
            format!("/{relative_root}")
        };
        Ok(Self {
            host,
            port,
            username,
            password_env,
            root,
            timeout: Duration::from_secs(timeout_seconds),
            connects: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Control-connection attempts made through this handle (per process).
    pub fn connect_count(&self) -> u64 {
        self.connects.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn connect(&self) -> Result<FtpStream> {
        self.connects
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let password = self.password()?;
        let address = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .with_context(|| format!("failed to resolve FTP host {}", self.host))?
            .next()
            .with_context(|| format!("FTP host {} resolved to no addresses", self.host))?;
        let mut ftp = FtpStream::connect_timeout(address, self.timeout)
            .with_context(|| format!("failed to connect to FTP {}:{}", self.host, self.port))?;
        ftp.get_ref().set_read_timeout(Some(self.timeout))?;
        ftp.get_ref().set_write_timeout(Some(self.timeout))?;
        ftp.login(&self.username, &password)
            .with_context(|| format!("failed to log in to FTP {}:{}", self.host, self.port))?;
        ftp.transfer_type(TransferFileType::Binary)
            .context("failed to enable binary FTP transfers")?;
        Ok(ftp)
    }

    fn password(&self) -> Result<String> {
        match std::env::var(&self.password_env) {
            Ok(password) if !password.is_empty() => return Ok(password),
            Ok(_) => bail!(
                "FTP password environment variable {} is empty",
                self.password_env
            ),
            Err(std::env::VarError::NotUnicode(_)) => bail!(
                "FTP password environment variable {} is not valid Unicode",
                self.password_env
            ),
            Err(std::env::VarError::NotPresent) => {}
        }

        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/security")
                .args([
                    "find-internet-password",
                    "-s",
                    &self.host,
                    "-P",
                    &self.port.to_string(),
                    "-a",
                    &self.username,
                    "-w",
                ])
                .output()
                .context("failed to query macOS Keychain for the FTP password")?;
            if output.status.success() {
                let password = String::from_utf8(output.stdout)
                    .context("FTP password from macOS Keychain is not valid Unicode")?;
                let password = password.trim_end_matches(['\r', '\n']).to_owned();
                if password.is_empty() {
                    bail!("FTP password stored in macOS Keychain is empty");
                }
                return Ok(password);
            }
        }

        bail!(
            "missing FTP credential: set environment variable {}{}",
            self.password_env,
            if cfg!(target_os = "macos") {
                " or add a matching macOS internet-password item"
            } else {
                ""
            }
        )
    }

    pub fn check_connection(&self) -> Result<()> {
        let mut ftp = self.connect()?;
        // CWD is widely supported and avoids requiring MLST support merely to
        // validate credentials and root accessibility.
        ftp.cwd(&self.root)
            .with_context(|| format!("FTP root is not accessible: {}", self.root))?;
        ftp.quit()
            .context("failed to close FTP doctor connection")?;
        Ok(())
    }

    /// Stream one FTP object directly into another storage backend. The media
    /// never occupies a second full-sized file on the Apple host; the
    /// destination backend still publishes through its own atomic temporary
    /// name.
    pub fn stream_to(
        &self,
        source_relative: &str,
        destination: &dyn Storage,
        destination_relative: &str,
    ) -> Result<()> {
        let remote = self.remote_path(source_relative)?;
        let destination_relative = validate_relative_path(destination_relative)?;
        let mut ftp = self.connect()?;
        ftp.retr(&remote, |reader| {
            destination
                .upload_atomic(&destination_relative, reader)
                .map_err(|error| {
                    FtpError::ConnectionError(std::io::Error::other(format!("{error:#}")))
                })
        })
        .with_context(|| {
            format!("failed to stream FTP file {remote} to destination {destination_relative}")
        })?;
        let _ = ftp.quit();
        Ok(())
    }

    /// Verify remote write and delete permission with a unique empty probe.
    /// This is used only by `doctor`; normal scans never create probe files.
    pub fn check_writable(&self, relative: &str, label: &str) -> Result<()> {
        let normalized = validate_relative_path(relative)?;
        let metadata = self
            .metadata(&normalized)?
            .with_context(|| format!("{label} does not exist"))?;
        if !metadata.is_dir {
            bail!("{label} is not a directory");
        }
        let probe_name = format!(
            ".subtrans-write-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let probe = if normalized.is_empty() {
            probe_name
        } else {
            format!("{normalized}/{probe_name}")
        };
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        self.upload_atomic(&probe, &mut empty)
            .with_context(|| format!("{label} is not writable"))?;
        self.remove(&probe)
            .with_context(|| format!("{label} write probe could not be removed"))?;
        Ok(())
    }

    fn remote_path(&self, relative: &str) -> Result<String> {
        let relative = validate_relative_path(relative)?;
        if relative.is_empty() {
            Ok(self.root.clone())
        } else if self.root == "/" {
            Ok(format!("/{relative}"))
        } else {
            Ok(format!("{}/{relative}", self.root))
        }
    }

    fn parse_listing(&self, ftp: &mut FtpStream, remote: &str) -> Result<Vec<RemoteFile>> {
        // Some NAS FTP servers answer `MLSD <absolute path>` with an empty
        // listing when the path contains square brackets, even though the
        // directory exists. Listing the directory from the inside (CWD plus
        // MLSD without a path argument) works, so use that for bracketed
        // names, and as a fallback whenever MLSD reports nothing at all.
        if needs_directory_listing(remote) {
            return self.parse_listing_from_directory(ftp, remote);
        }
        let listing = match ftp.mlsd(Some(remote)) {
            Ok(lines) => lines
                .into_iter()
                .map(|line| RemoteFile::try_from(line).map_err(anyhow::Error::from))
                .collect::<Result<Vec<RemoteFile>>>()?,
            Err(_) => ftp
                .list(Some(remote))
                .with_context(|| format!("failed to list FTP directory {remote}"))?
                .into_iter()
                .map(|line| RemoteFile::try_from(line).map_err(anyhow::Error::from))
                .collect::<Result<Vec<RemoteFile>>>()?,
        };
        if listing.is_empty() {
            return self.parse_listing_from_directory(ftp, remote);
        }
        Ok(listing)
    }

    /// List a directory by entering it first and running MLSD without a path.
    ///
    /// A bracketed absolute path makes some NAS servers return an empty
    /// listing, and the same happens for a missing directory, so this path
    /// fails loudly (CWD error) instead of silently reporting "empty".
    fn parse_listing_from_directory(
        &self,
        ftp: &mut FtpStream,
        remote: &str,
    ) -> Result<Vec<RemoteFile>> {
        let previous = ftp.pwd().unwrap_or_else(|_| "/".to_string());
        let listing = (|| -> Result<Vec<RemoteFile>> {
            ftp.cwd(remote)
                .with_context(|| format!("failed to enter FTP directory {remote}"))?;
            let lines = match ftp.mlsd(None) {
                Ok(lines) => lines,
                Err(_) => ftp
                    .list(None)
                    .with_context(|| format!("failed to list FTP directory {remote}"))?,
            };
            lines
                .into_iter()
                .map(|line| RemoteFile::try_from(line).map_err(anyhow::Error::from))
                .collect()
        })();
        let _ = ftp.cwd(previous);
        listing
    }

    fn list_directory(
        &self,
        ftp: &mut FtpStream,
        relative: &str,
        output: &mut Vec<FileEntry>,
    ) -> Result<()> {
        let remote = self.remote_path(relative)?;
        let listing = self.parse_listing(ftp, &remote)?;
        for item in listing {
            let name = item.name();
            if name == "." || name == ".." {
                continue;
            }
            // An FTP server controls listing text; validate it before using it
            // as part of another command.
            if name.contains('/') {
                bail!("FTP server returned an entry name containing '/': {name:?}");
            }
            validate_relative_path(name)
                .with_context(|| format!("FTP server returned unsafe entry name {name:?}"))?;
            if item.is_symlink() {
                bail!("FTP symbolic links are not supported: {name:?}");
            }
            let path = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            let entry = FileEntry {
                path: path.clone(),
                size: item.size() as u64,
                is_dir: item.is_directory(),
                modified: Some(item.modified()),
            };
            output.push(entry);
            if item.is_directory() {
                self.list_directory(ftp, &path, output)?;
            }
        }
        Ok(())
    }

    fn create_remote_parents(&self, ftp: &mut FtpStream, relative: &str) -> Result<()> {
        let normalized = validate_relative_path(relative)?;
        let mut parts: Vec<&str> = normalized.split('/').collect();
        parts.pop();
        let mut current = String::new();
        for part in parts {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(part);
            let remote = self.remote_path(&current)?;
            if let Err(error) = ftp.mkdir(&remote) {
                // MKD commonly reports an error for an existing directory;
                // CWD is more broadly supported than MLST and proves that
                // ignoring the error is safe.
                if ftp.cwd(&remote).is_err() {
                    return Err(error)
                        .with_context(|| format!("failed to create FTP directory {remote}"));
                }
                ftp.cwd(&self.root)
                    .with_context(|| format!("failed to restore FTP root {}", self.root))?;
            }
        }
        Ok(())
    }

    fn metadata_from_listing(
        &self,
        ftp: &mut FtpStream,
        relative: &str,
    ) -> Result<Option<FileEntry>> {
        if relative.is_empty() {
            ftp.cwd(&self.root)
                .with_context(|| format!("FTP root is not accessible: {}", self.root))?;
            return Ok(Some(FileEntry {
                path: String::new(),
                size: 0,
                is_dir: true,
                modified: None,
            }));
        }
        let (parent, requested_name) = relative.rsplit_once('/').unwrap_or(("", relative));
        let parent_remote = self.remote_path(parent)?;
        let listing = self.parse_listing(ftp, &parent_remote)?;
        let mut case_insensitive_match = None;
        for item in listing {
            let name = item.name();
            if name.contains('/') || item.is_symlink() {
                continue;
            }
            let entry = FileEntry {
                path: relative.to_owned(),
                size: item.size() as u64,
                is_dir: item.is_directory(),
                modified: Some(item.modified()),
            };
            if name == requested_name {
                return Ok(Some(entry));
            }
            if name.eq_ignore_ascii_case(requested_name) {
                if case_insensitive_match.is_some() {
                    bail!(
                        "FTP directory contains ambiguous case-insensitive matches for {relative}"
                    );
                }
                case_insensitive_match = Some(entry);
            }
        }
        Ok(case_insensitive_match)
    }

    /// The `MLST`-independent way to answer "what is this path?": `SIZE` for the
    /// exact byte count, plus the parent-directory listing for the timestamp.
    ///
    /// Two callers, both about `MLST` being unusable on this server:
    ///
    /// * `MLST` was rejected, or answered `Ok` while carrying no facts at all —
    ///   see [`mlst_reply_has_facts`];
    /// * the path contains `[` or `]`, where `MLST` is not even attempted, see
    ///   [`should_query_mlst`].
    ///
    /// `mlst_error` carries the rejected reply, if there was one, purely so that
    /// a `550` there can be recognised as an ordinary missing path when both
    /// fallback legs also say "not there".
    fn metadata_from_size_and_listing(
        &self,
        ftp: &mut FtpStream,
        normalized: &str,
        remote: &str,
        mlst_error: Option<FtpError>,
    ) -> Result<Option<FileEntry>> {
        // Synology may reject MLST for valid file names containing square
        // brackets. SIZE still addresses those files exactly; retain a listing
        // timestamp when available, but do not let a listing-name quirk turn a
        // proven file into a false negative.
        if let Ok(size) = ftp.size(remote) {
            let modified = self
                .metadata_from_listing(ftp, normalized)
                .ok()
                .flatten()
                .and_then(|entry| entry.modified);
            return Ok(Some(FileEntry {
                path: normalized.to_owned(),
                size: size as u64,
                is_dir: false,
                modified,
            }));
        }
        match self.metadata_from_listing(ftp, normalized) {
            Ok(value) => Ok(value),
            Err(list_error) => match mlst_error {
                Some(error) if Self::is_not_found(&error) => Ok(None),
                Some(error) => Err(error).with_context(|| {
                    format!(
                        "failed to inspect FTP path {remote}; directory-list fallback also failed: {list_error:#}"
                    )
                }),
                // The server refused to report any facts and the parent listing
                // also says the entry is not there: that is an ordinary missing
                // path, not a file.
                None if Self::is_not_found_wrapped(&list_error) => Ok(None),
                None => Err(list_error)
                    .with_context(|| format!("failed to inspect FTP path {remote}")),
            },
        }
    }

    fn is_not_found(error: &FtpError) -> bool {
        matches!(error, FtpError::UnexpectedResponse(response) if response.status.code() == 550)
    }

    /// The same question for an error that has already been wrapped, such as
    /// the one `metadata_from_listing` hands back.
    fn is_not_found_wrapped(error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<FtpError>()
            .is_some_and(Self::is_not_found)
    }
}

/// Whether a remote path must be listed by entering it (CWD + `MLSD` without
/// a path argument) instead of passing it as an `MLSD` argument.
///
/// Rule: **any path containing `[` or `]` is always listed from inside the
/// directory**, never by passing the path as an `MLSD`/`LIST` argument.
///
/// Why (measured on the production NAS, 2026-10-27): the server answers
/// `MLSD <bracketed path>` with a *successful but empty* listing for
/// directories that exist and hold content, so callers cannot tell that
/// apart from a genuinely missing or empty directory. Sampled evidence:
///
/// | path                 | `MLSD <path>` | `CWD` + `MLSD` |
/// |----------------------|---------------|----------------|
/// | `/TV/[ChineseTVs]`   | 0 entries     | 21 entries     |
/// | `/TV/[A.B.C]`        | 0 entries     | 80 entries     |
/// | `/TV/[G.H.I.J.K]`    | 0 entries     | 52 entries     |
///
/// The same probe showed this is specific to brackets and **not** to
/// non-ASCII names or spaces: `/Downloads/华语十佳` and its Chinese
/// sub-directories list correctly either way, plain directories such as
/// `/TV` (25 entries) and `/MOVIE` (21 entries) agree across all four
/// listing methods, and the server rejects wildcards (`MLSD 'PTU*'` -> 550),
/// so this is not glob expansion either.
///
/// Regression coverage: `tests/ftp_bracket_realrun.rs` pins the three
/// sampled paths against the real NAS (ignored by default), and the unit
/// tests below pin the routing rule itself.
fn needs_directory_listing(remote: &str) -> bool {
    remote.contains('[') || remote.contains(']')
}

/// Whether `metadata()` may issue `MLST` for this relative path at all.
///
/// Bracketed paths must **not** be sent to `MLST` — not merely "have their reply
/// distrusted". Measured on the production NAS (2026-11-18, one file, one
/// session, commands in this order):
///
/// ```text
/// SIZE /X-Movie/2000s/Poseidon.2006…/Poseidon…AAC5.1-[YTS.MX].mp4   -> Ok(1944996054)
/// MLST /X-Movie/2000s/Poseidon.2006…/Poseidon…AAC5.1-[YTS.MX].mp4   -> Err(550 "…: No such file or directory")
/// SIZE (same path, same session, after the failed MLST)              -> Err
/// MLSD (parent directory of the same session, after the failed MLST) -> Ok(<empty>)
/// ```
///
/// So the rejected reply leaves the control connection out of step: every later
/// command in that session fails or comes back empty. Asking `MLST` first and
/// then falling back was therefore not enough — both fallback legs were already
/// dead, and `metadata()` reported a real 1.9 GB video as `None`, which the
/// new-artifact gate surfaced as 58 false `NO_VIDEO` verdicts (all of them
/// bracketed video names). Skipping `MLST` for these paths keeps the session
/// clean, and `SIZE` plus the parent listing answer the question exactly.
///
/// Regression coverage: `tests/ftp_bracket_realrun.rs` (`#[ignore]`d, live NAS)
/// pins `metadata()` on a bracketed file against the raw `SIZE`, and the unit
/// tests below pin this routing rule.
fn should_query_mlst(relative: &str) -> bool {
    !needs_directory_listing(relative)
}

/// Whether an `MLST` reply actually carries facts.
///
/// Why this exists (measured on the production NAS, 2026-11-17): the same
/// server that answers `MLSD <bracketed path>` with an empty listing also
/// answers `MLST <bracketed path>` with a *successful* `250` response that has
/// **no fact line at all**, while `SIZE` on the very same file still returns
/// the exact size. Sampled evidence, one file, two commands:
///
/// | command                              | reply                                              |
/// |--------------------------------------|----------------------------------------------------|
/// | `MLST /TV/[O.P.Q.R]/…/<x>.mkv`       | `250- Start of list …` / `250 End of list` (no facts) |
/// | `SIZE /TV/[O.P.Q.R]/…/<x>.mkv`       | `812598025`                                        |
///
/// suppaftp reports that reply as `Ok`, and `suppaftp::list::File::try_from`
/// on it yields the defaults `size = 0` and `modified = UNIX_EPOCH`. Feeding
/// that into `artifact::video_identity` produces a fingerprint that no longer
/// describes the file (it only encodes the path), so a replaced or re-downloaded
/// video would still look unchanged, and a manifest written by another code
/// path would never match again. A facts-carrying `MLST` line always contains
/// at least one `key=value` fact, so require one before trusting the reply.
fn mlst_reply_has_facts(reply: &str) -> bool {
    reply.contains("type=") || reply.contains("size=") || reply.contains("modify=")
}

impl Storage for FtpStorage {
    fn list_recursive(&self, relative: &str) -> Result<Vec<FileEntry>> {
        let normalized = validate_relative_path(relative)?;
        let mut ftp = self.connect()?;
        let mut output = Vec::new();
        self.list_directory(&mut ftp, &normalized, &mut output)?;
        output.sort_by(|a, b| a.path.cmp(&b.path));
        let _ = ftp.quit();
        Ok(output)
    }

    fn exists(&self, relative: &str) -> Result<bool> {
        let normalized = validate_relative_path(relative)?;
        if normalized.is_empty() {
            let mut ftp = self.connect()?;
            ftp.cwd(&self.root)
                .with_context(|| format!("FTP root is not accessible: {}", self.root))?;
            let _ = ftp.quit();
            return Ok(true);
        }
        let remote = self.remote_path(&normalized)?;
        let mut ftp = self.connect()?;
        // Synology FTP can reject MLST for otherwise valid names containing
        // characters such as square brackets. SIZE is exact for files; the
        // parent-directory listing remains the portable fallback for folders
        // and servers without SIZE support.
        let exists = match ftp.size(&remote) {
            Ok(_) => true,
            Err(size_error) => match self.metadata_from_listing(&mut ftp, &normalized) {
                Ok(value) => value.is_some(),
                // A destination whose parent hierarchy has not been created
                // yet makes both SIZE and parent LIST return 550. That is an
                // ordinary non-existent path, not a storage failure.
                Err(_) if Self::is_not_found(&size_error) => false,
                Err(list_error) => return Err(list_error),
            },
        };
        let _ = ftp.quit();
        Ok(exists)
    }

    fn metadata(&self, relative: &str) -> Result<Option<FileEntry>> {
        let normalized = validate_relative_path(relative)?;
        let remote = self.remote_path(&normalized)?;
        let mut ftp = self.connect()?;
        let result = if should_query_mlst(&normalized) {
            match ftp.mlst(Some(&remote)) {
                Ok(line) if mlst_reply_has_facts(&line) => {
                    let file = RemoteFile::try_from(line)
                        .with_context(|| format!("failed to parse FTP metadata for {remote}"))?;
                    if file.is_symlink() {
                        bail!("FTP symbolic links are not supported: {remote}");
                    }
                    Ok(Some(FileEntry {
                        path: normalized,
                        size: file.size() as u64,
                        is_dir: file.is_directory(),
                        modified: Some(file.modified()),
                    }))
                }
                // Either `MLST` was rejected, or it answered successfully while
                // carrying no facts at all (see [`mlst_reply_has_facts`]). Both
                // cases take the same fallback: `SIZE` plus the parent-directory
                // listing. Bracketed paths never reach this arm — they skip
                // `MLST` entirely, see [`should_query_mlst`].
                mlst => {
                    // `Ok(_)` here means "answered, but carried no facts"; both
                    // cases reach this arm, and only the rejected one has an error
                    // to keep for the missing-path decision below.
                    self.metadata_from_size_and_listing(&mut ftp, &normalized, &remote, mlst.err())
                }
            }
        } else {
            // Bracketed path: `MLST` is never attempted. Its rejected reply
            // leaves the session out of step, which used to take both fallback
            // legs down with it and report a real file as missing — see
            // `should_query_mlst`.
            self.metadata_from_size_and_listing(&mut ftp, &normalized, &remote, None)
        };
        let _ = ftp.quit();
        result
    }

    fn read(&self, relative: &str) -> Result<Vec<u8>> {
        let remote = self.remote_path(relative)?;
        let mut ftp = self.connect()?;
        let cursor = ftp
            .retr_as_buffer(&remote)
            .with_context(|| format!("failed to read FTP file {remote}"))?;
        let _ = ftp.quit();
        Ok(cursor.into_inner())
    }

    fn download(&self, relative: &str, destination: &Path) -> Result<()> {
        let remote = self.remote_path(relative)?;
        let mut ftp = self.connect()?;
        let file = std::fs::File::create(destination)
            .with_context(|| format!("failed to create {}", destination.display()))?;
        let mut writer = BufWriter::new(file);
        ftp.retr(&remote, |reader| {
            std::io::copy(reader, &mut writer)
                .map(|_| ())
                .map_err(FtpError::ConnectionError)
        })
        .with_context(|| format!("failed to download FTP file {remote}"))?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        let _ = ftp.quit();
        Ok(())
    }

    fn upload_atomic(&self, relative: &str, source: &mut dyn Read) -> Result<()> {
        let normalized = validate_relative_path(relative)?;
        if normalized.is_empty() {
            bail!("operation requires a non-root FTP path");
        }
        let final_path = self.remote_path(&normalized)?;
        let temporary_path = format!(
            "{final_path}.subtrans-part-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mut ftp = self.connect()?;
        self.create_remote_parents(&mut ftp, &normalized)?;
        let result = (|| -> Result<()> {
            let mut stream = ftp
                .put_with_stream(&temporary_path)
                .with_context(|| format!("failed to start FTP upload {temporary_path}"))?;
            let uploaded = std::io::copy(source, &mut stream)
                .with_context(|| format!("failed while uploading FTP file {temporary_path}"))?;
            ftp.finalize_put_stream(stream)
                .with_context(|| format!("failed to finalize FTP upload {temporary_path}"))?;
            let remote_size = ftp
                .size(&temporary_path)
                .with_context(|| format!("failed to verify FTP upload size {temporary_path}"))?;
            if remote_size as u64 != uploaded {
                bail!(
                    "FTP upload size mismatch for {temporary_path}: sent {uploaded}, server reports {remote_size}"
                );
            }
            let backup_path = format!(
                "{final_path}.subtrans-backup-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let final_exists = ftp.size(&final_path).is_ok() || ftp.mlst(Some(&final_path)).is_ok();
            if final_exists {
                ftp.rename(&final_path, &backup_path).with_context(|| {
                    format!("failed to protect existing FTP destination {final_path}")
                })?;
            }
            if let Err(error) = ftp.rename(&temporary_path, &final_path) {
                if final_exists {
                    let _ = ftp.rename(&backup_path, &final_path);
                }
                return Err(error).with_context(|| {
                    format!(
                        "failed to atomically promote FTP file {temporary_path} to {final_path}"
                    )
                });
            }
            if final_exists && let Err(error) = ftp.rm(&backup_path) {
                eprintln!(
                    "FTP publish succeeded but backup cleanup failed path={backup_path} error={error}"
                );
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = ftp.rm(&temporary_path);
        }
        let _ = ftp.quit();
        result
    }

    fn create_dir_all(&self, relative: &str) -> Result<()> {
        let normalized = validate_relative_path(relative)?;
        let mut ftp = self.connect()?;
        let fake_leaf = if normalized.is_empty() {
            String::new()
        } else {
            format!("{normalized}/.subtrans-directory-leaf")
        };
        self.create_remote_parents(&mut ftp, &fake_leaf)?;
        let _ = ftp.quit();
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let from_relative = validate_relative_path(from)?;
        let to_relative = validate_relative_path(to)?;
        if from_relative.is_empty() || to_relative.is_empty() {
            bail!("refusing to rename the FTP storage root");
        }
        if self.metadata(&to_relative)?.is_some() {
            bail!("refusing to overwrite existing FTP destination {to_relative}");
        }
        let from = self.remote_path(&from_relative)?;
        let to = self.remote_path(&to_relative)?;
        let mut ftp = self.connect()?;
        self.create_remote_parents(&mut ftp, &to_relative)?;
        ftp.rename(&from, &to)
            .with_context(|| format!("failed to rename FTP path {from} to {to}"))?;
        let _ = ftp.quit();
        Ok(())
    }

    fn remove(&self, relative: &str) -> Result<()> {
        let normalized = validate_relative_path(relative)?;
        if normalized.is_empty() {
            bail!("refusing to remove FTP storage root");
        }
        let remote = self.remote_path(&normalized)?;
        let mut ftp = self.connect()?;
        match ftp.rm(&remote) {
            Ok(()) => {}
            Err(file_error) => ftp
                .rmdir(&remote)
                .map_err(|_| file_error)
                .with_context(|| format!("failed to remove FTP path {remote}"))?,
        }
        let _ = ftp.quit();
        Ok(())
    }

    fn sha256(&self, relative: &str) -> Result<String> {
        let remote = self.remote_path(relative)?;
        let mut ftp = self.connect()?;
        let hash = ftp
            .retr(&remote, |reader| {
                hash_reader(reader).map_err(|error| {
                    FtpError::ConnectionError(std::io::Error::other(error.to_string()))
                })
            })
            .with_context(|| format!("failed to hash FTP file {remote}"))?;
        let _ = ftp.quit();
        Ok(hash)
    }

    fn local_path(&self, _relative: &str) -> Result<Option<std::path::PathBuf>> {
        Ok(None)
    }

    fn local_path_for_write(&self, _relative: &str) -> Result<Option<std::path::PathBuf>> {
        Ok(None)
    }

    fn connect_count(&self) -> u64 {
        FtpStorage::connect_count(self)
    }
}

#[cfg(test)]
mod tests {
    use super::{mlst_reply_has_facts, needs_directory_listing, should_query_mlst};

    /// The false-`NO_VIDEO` defect of 2026-11-18: a bracketed path must never be
    /// offered to `MLST` in the first place, because the rejected `550` reply
    /// leaves the session out of step and the `SIZE` plus parent-listing legs
    /// then fail as well — turning a real 1.9 GB video into `metadata() = None`.
    /// Bracketed names are common in this library (`…-[YTS.MX].mp4`): 58 of them
    /// were wrongly declared missing before this rule existed.
    #[test]
    fn bracketed_paths_never_reach_mlst() {
        assert!(!should_query_mlst(
            "X-Movie/2000s/Poseidon.2006.1080p.BluRay.5.1.YTS.MX/Poseidon.2006.1080p.BluRay.x264.AAC5.1-[YTS.MX].mp4"
        ));
        assert!(!should_query_mlst("TV/[A.B.C]/Show/S01/Show.S01E01.mkv"));
        assert!(!should_query_mlst("TV/Show/S01/partial]name.mkv"));
    }

    /// Plain paths keep the fast single-round-trip `MLST` path; this change must
    /// not cost every other file in the library an extra command.
    #[test]
    fn plain_paths_still_ask_mlst_first() {
        assert!(should_query_mlst(
            "X-Movie/2000s/Show.2024.1080p.WEBRip.mp4"
        ));
        assert!(should_query_mlst("TV/Show/S01/Show S01E01.mkv"));
        assert!(should_query_mlst("MOVIE/2026/Show.2026 (2160p)/Show.mkv"));
    }

    #[test]
    fn bracketed_paths_are_listed_from_inside_the_directory() {
        assert!(needs_directory_listing("/volume1/媒体/[TV] Show/Season 01"));
        assert!(needs_directory_listing("/media/Show [2024]/S01E01"));
        assert!(needs_directory_listing("/media/partial]name"));
    }

    #[test]
    fn plain_paths_keep_the_mlsd_argument_path() {
        assert!(!needs_directory_listing("/"));
        assert!(!needs_directory_listing("/volume1/媒体/Show/Season 01"));
        assert!(!needs_directory_listing("/media/Movie (2024)"));
    }

    /// The `250`-without-facts reply the NAS sends for bracketed paths must not
    /// be treated as metadata; `metadata()` routes it to the `SIZE` plus
    /// parent-listing fallback instead of publishing `size = 0` / epoch 0.
    #[test]
    fn mlsd_replies_without_facts_are_rejected() {
        assert!(!mlst_reply_has_facts(""));
        assert!(!mlst_reply_has_facts("   "));
        assert!(!mlst_reply_has_facts(
            "/TV/[O.P.Q.R]/Pierre.2026.S01.1080p.BluRay.HEVC.x265.5.1.BONE/Pierre.2026.S01E01.mkv"
        ));
    }

    #[test]
    fn mlsd_replies_with_facts_are_accepted() {
        assert!(mlst_reply_has_facts(
            "type=file;size=812598025;modify=20261116021939;UNIX.mode=0644; /TV/[O.P.Q.R]/x.mkv"
        ));
        assert!(mlst_reply_has_facts("type=cdir; /TV"));
        assert!(mlst_reply_has_facts("size=690; x.json"));
        assert!(mlst_reply_has_facts("modify=20261116021939; x.mkv"));
    }
}
