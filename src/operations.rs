use crate::model::RenamePlan;
use anyhow::{Context, Result};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use tempfile::{NamedTempFile, TempDir};

/// Apply a video and its subtitles as one group, rolling back completed moves
/// if a later subtitle fails.
pub(crate) fn apply_rename_group(plan: &RenamePlan, force_copy: bool) -> Result<()> {
    let mut completed = Vec::new();

    let identity = apply_move(&plan.source, &plan.destination, force_copy)?;
    completed.push(CompletedMove {
        source: &plan.source,
        destination: &plan.destination,
        identity,
    });

    for subtitle in &plan.subtitles {
        match apply_move(&subtitle.source, &subtitle.destination, force_copy) {
            Ok(identity) => completed.push(CompletedMove {
                source: &subtitle.source,
                destination: &subtitle.destination,
                identity,
            }),
            Err(error) => {
                return match rollback_moves(&completed) {
                    Ok(()) => Err(error).with_context(|| {
                        format!(
                            "subtitle move failed for {}; completed group changes were rolled back",
                            subtitle.source.display()
                        )
                    }),
                    Err(rollback_error) => Err(error).with_context(|| {
                        format!(
                            "subtitle move failed for {}; rollback also failed: {rollback_error:#}",
                            subtitle.source.display()
                        )
                    }),
                }
            }
        }
    }
    Ok(())
}

struct CompletedMove<'a> {
    source: &'a Path,
    destination: &'a Path,
    identity: FileIdentity,
}

fn rollback_moves(completed: &[CompletedMove<'_>]) -> Result<()> {
    let mut errors = Vec::new();
    for CompletedMove {
        source,
        destination,
        identity,
    } in completed.iter().rev()
    {
        #[cfg(unix)]
        let outcome = stage_and_publish(destination, source, false, *identity);
        #[cfg(not(unix))]
        let outcome = apply_move(destination, source, false);
        if let Err(error) = outcome {
            errors.push(format!(
                "{} -> {}: {error:#}",
                destination.display(),
                source.display()
            ));
        }
    }
    if !errors.is_empty() {
        anyhow::bail!(errors.join("; "));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    created: Option<std::time::SystemTime>,
}

impl FileIdentity {
    #[cfg(unix)]
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            created: metadata.created().ok(),
        }
    }

    #[cfg(not(unix))]
    fn from_metadata(_: &fs::Metadata) -> Self {
        Self {}
    }

    fn at(path: &Path) -> Result<Self> {
        fs::symlink_metadata(path)
            .with_context(|| format!("failed to inspect {}", path.display()))
            .map(|metadata| Self::from_metadata(&metadata))
    }

    fn require_at(self, path: &Path) -> Result<()> {
        anyhow::ensure!(
            self == Self::at(path)?,
            "{} was replaced; refusing to move a different file",
            path.display()
        );
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
enum Destination {
    Vacant,
    CaseAlias(FileIdentity),
    Occupied,
}

pub(crate) fn group_conflict(plan: &RenamePlan) -> Result<Option<&Path>> {
    if classify_destination(&plan.source, &plan.destination)? == Destination::Occupied {
        return Ok(Some(&plan.destination));
    }
    for subtitle in &plan.subtitles {
        if classify_destination(&subtitle.source, &subtitle.destination)? == Destination::Occupied {
            return Ok(Some(&subtitle.destination));
        }
    }
    Ok(None)
}

fn classify_destination(from: &Path, to: &Path) -> Result<Destination> {
    let metadata = match fs::symlink_metadata(to) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Destination::Vacant),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to inspect destination {}", to.display()))
        }
    };
    if is_case_alias(from, to, &metadata)? {
        return Ok(Destination::CaseAlias(FileIdentity::from_metadata(
            &metadata,
        )));
    }
    Ok(Destination::Occupied)
}

#[cfg(unix)]
fn is_case_alias(from: &Path, to: &Path, to_metadata: &fs::Metadata) -> Result<bool> {
    let (Some(from_name), Some(to_name)) = (from.file_name(), to.file_name()) else {
        return Ok(false);
    };
    if from_name == to_name || !to_metadata.is_file() {
        return Ok(false);
    }
    let (Some(from_text), Some(to_text)) = (from_name.to_str(), to_name.to_str()) else {
        return Ok(false);
    };
    if from_text.to_lowercase() != to_text.to_lowercase() {
        return Ok(false);
    }
    let Ok(from_metadata) = fs::symlink_metadata(from) else {
        return Ok(false);
    };
    if !from_metadata.is_file()
        || FileIdentity::from_metadata(&from_metadata) != FileIdentity::from_metadata(to_metadata)
        || fs::canonicalize(parent_directory(from))? != fs::canonicalize(parent_directory(to))?
    {
        return Ok(false);
    }

    // An inode match alone is insufficient: a hard link is a separate name.
    // Require the source's exact directory entry and the absence of an exact target.
    let mut exact_source = false;
    for entry in fs::read_dir(parent_directory(from))? {
        let name = entry?.file_name();
        if name == to_name {
            return Ok(false);
        }
        exact_source |= name == from_name;
    }
    Ok(exact_source)
}

#[cfg(not(unix))]
fn is_case_alias(_: &Path, _: &Path, _: &fs::Metadata) -> Result<bool> {
    Ok(false)
}

/// Direct-file CLI arguments can use a case alias. Keep the actual basename
/// for metadata matching and leave an exact directory entry unchanged.
pub(crate) fn exact_input_spelling(path: &Path) -> Result<std::path::PathBuf> {
    #[cfg(unix)]
    {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_file() {
            let entries = fs::read_dir(parent_directory(path))?;
            for entry in entries {
                let name = entry?.file_name();
                if Some(name.as_os_str()) == path.file_name() {
                    break;
                }
                let candidate = path.with_file_name(name);
                if is_case_alias(&candidate, path, &metadata)? {
                    return Ok(candidate);
                }
            }
        }
    }
    Ok(path.to_path_buf())
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|part| !part.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Move without replacing an existing destination.
pub(crate) fn apply_move(from: &Path, to: &Path, force_copy: bool) -> Result<FileIdentity> {
    fs::create_dir_all(parent_directory(to)).context("failed to create destination directory")?;
    match classify_destination(from, to)? {
        Destination::Vacant => move_noclobber(from, to, force_copy, MoveSource::Original),
        Destination::CaseAlias(identity) => stage_and_publish(from, to, force_copy, identity),
        Destination::Occupied => anyhow::bail!("destination already exists: {}", to.display()),
    }
}

const STAGED_NAME: &str = "original";

fn stage_and_publish(
    from: &Path,
    to: &Path,
    force_copy: bool,
    identity: FileIdentity,
) -> Result<FileIdentity> {
    identity.require_at(from)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".mnamer-case-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let staging = builder
        .tempdir_in(parent_directory(from))
        .context("failed to create private staging directory for rename")?;
    let staged = staging.path().join(STAGED_NAME);

    // The stage is a new private directory on the source filesystem. Renaming
    // into it captures one entry atomically without a link/unlink race at source.
    fs::rename(from, &staged).with_context(|| format!("could not stage {}", from.display()))?;
    if let Err(error) = identity.require_at(&staged) {
        return restore_staged(staging, from, error);
    }
    publish_case_change(staging, from, to, force_copy)
}

fn publish_case_change(
    staging: TempDir,
    from: &Path,
    to: &Path,
    force_copy: bool,
) -> Result<FileIdentity> {
    let staged = staging.path().join(STAGED_NAME);
    if let Err(error) = fs::create_dir_all(parent_directory(to)) {
        return restore_staged(staging, from, error.into());
    }
    match move_noclobber(&staged, to, force_copy, MoveSource::PrivateStage) {
        Ok(identity) => Ok(identity),
        Err(error) if error.is::<RetainedPublication>() => {
            let _recovery_directory = staging.keep();
            Err(error)
        }
        Err(error) => restore_staged(staging, from, error),
    }
}

fn restore_staged(staging: TempDir, from: &Path, error: anyhow::Error) -> Result<FileIdentity> {
    let staged = staging.path().join(STAGED_NAME);
    match move_noclobber(&staged, from, false, MoveSource::PrivateStage) {
        Ok(_) => Err(error).context("staged rename failed; original filename was restored"),
        Err(rollback_error) => {
            let _recovery_directory = staging.keep();
            Err(error).with_context(|| {
                format!(
                    "staged rename failed; rollback also failed: {rollback_error:#}; recoverable file retained at {}",
                    staged.display()
                )
            })
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoveSource {
    Original,
    PrivateStage,
}

#[derive(Debug, thiserror::Error)]
#[error("could not remove staged file {staged} after publishing {destination}; both paths were left in place: {reason}")]
struct RetainedPublication {
    staged: std::path::PathBuf,
    destination: std::path::PathBuf,
    #[source]
    reason: std::io::Error,
}

impl RetainedPublication {
    fn new(staged: &Path, destination: &Path, reason: std::io::Error) -> Self {
        Self {
            staged: staged.to_path_buf(),
            destination: destination.to_path_buf(),
            reason,
        }
    }
}

/// Publish with a no-clobber hard link where supported, otherwise copy safely.
fn move_noclobber(
    from: &Path,
    to: &Path,
    force_copy: bool,
    source: MoveSource,
) -> Result<FileIdentity> {
    match fs::symlink_metadata(to) {
        Ok(_) => anyhow::bail!("destination already exists: {}", to.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to inspect destination {}", to.display()))
        }
    }
    if !force_copy {
        let identity = FileIdentity::at(from)?;
        match std::fs::hard_link(from, to) {
            Ok(()) => {
                identity.require_at(to)?;
                identity.require_at(from)?;
                if let Err(error) = std::fs::remove_file(from) {
                    if source == MoveSource::PrivateStage {
                        return Err(RetainedPublication::new(from, to, error).into());
                    }
                    return match std::fs::remove_file(to) {
                        Ok(()) => Err(error).with_context(|| {
                            format!(
                                "could not remove original {}; newly created destination was rolled back",
                                from.display()
                            )
                        }),
                        Err(cleanup_error) => Err(error).with_context(|| {
                            format!(
                                "could not remove original {}; cleanup of newly created destination {} also failed: {cleanup_error}",
                                from.display(),
                                to.display()
                            )
                        }),
                    };
                }
                return Ok(identity);
            }
            Err(error) if std::fs::symlink_metadata(to).is_ok() => {
                anyhow::bail!(
                    "destination appeared before the move completed and was left unchanged: {} ({error})",
                    to.display()
                );
            }
            Err(_) => {}
        }
    }
    copy_then_delete(from, to, source)
}

fn copy_then_delete(from: &Path, to: &Path, source_kind: MoveSource) -> Result<FileIdentity> {
    let parent = parent_directory(to);
    let mut source = File::open(from).context("failed to open source file for copying")?;
    let source_permissions = source
        .metadata()
        .context("failed to read source file metadata")?
        .permissions();
    let mut temporary =
        NamedTempFile::new_in(parent).context("failed to create temporary destination file")?;

    std::io::copy(&mut source, temporary.as_file_mut())
        .context("failed while copying file to temporary destination")?;
    temporary
        .as_file_mut()
        .set_permissions(source_permissions)
        .context("failed to preserve source file permissions")?;
    temporary
        .as_file_mut()
        .sync_all()
        .context("failed to finish writing temporary destination file")?;

    let published_identity = FileIdentity::from_metadata(
        &temporary
            .as_file()
            .metadata()
            .context("failed to identify the copied destination")?,
    );
    temporary
        .persist_noclobber(to)
        .map_err(|error| error.error)
        .context("failed to publish copied file at destination")?;
    if source_kind == MoveSource::PrivateStage {
        published_identity.require_at(to)?;
    }
    if let Err(error) = std::fs::remove_file(from) {
        if source_kind == MoveSource::PrivateStage {
            return Err(RetainedPublication::new(from, to, error).into());
        }
        return match std::fs::remove_file(to) {
            Ok(()) => Err(error).context(
                "failed to remove original file after copy; published destination was rolled back",
            ),
            Err(cleanup_error) => Err(error).context(format!(
                "failed to remove original file after copy; cleanup of published destination also failed: {cleanup_error}"
            )),
        };
    }
    Ok(published_identity)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::model::SubtitlePlan;

    #[test]
    fn grouped_failure_restores_original_spelling_and_contents() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Sample.MKV");
        let destination = directory.path().join("sample.mkv");
        fs::write(&source, b"keep the original").unwrap();
        let plan = RenamePlan {
            source: source.clone(),
            destination,
            subtitles: vec![SubtitlePlan {
                source: directory.path().join("missing.SRT"),
                destination: directory.path().join("sample.srt"),
            }],
        };
        let error = apply_rename_group(&plan, false).unwrap_err();
        assert!(error
            .to_string()
            .contains("completed group changes were rolled back"));
        let names: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [source.file_name().unwrap()]);
        assert_eq!(fs::read(&source).unwrap(), b"keep the original");
    }

    #[test]
    fn an_existing_hardlink_or_symlink_is_never_treated_as_the_source_entry() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Sample.MKV");
        let same_case = directory.path().join("sample.mkv");
        fs::write(&source, b"keep the original").unwrap();

        // On a case-sensitive filesystem, both case variants can be separate hard links.
        if !same_case.exists() {
            fs::hard_link(&source, &same_case).unwrap();
            assert!(apply_move(&source, &same_case, false).is_err());
            assert!(source.exists());
            assert!(same_case.exists());
        }
        let other = directory.path().join("Other.MKV");
        fs::hard_link(&source, &other).unwrap();
        assert!(apply_move(&source, &other, false).is_err());
        let other_alias = directory.path().join("other.mkv");
        if other_alias.exists() {
            assert!(apply_move(&source, &other_alias, false).is_err());
        }
        let symlink = directory.path().join("symlink.mkv");
        std::os::unix::fs::symlink(&source, &symlink).unwrap();
        assert!(apply_move(&source, &symlink, false).is_err());
        assert!(fs::symlink_metadata(symlink)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&source).unwrap(), b"keep the original");
    }

    #[test]
    fn rollback_leaves_an_externally_replaced_output_unchanged() {
        for force_copy in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("Source.MKV");
            let destination = directory.path().join("source.mkv");
            let retained = directory.path().join("elsewhere.mkv");
            fs::write(&source, b"original").unwrap();
            let identity = apply_move(&source, &destination, force_copy).unwrap();
            fs::rename(&destination, &retained).unwrap();
            fs::write(&destination, b"replacement").unwrap();
            let completed = [CompletedMove {
                source: &source,
                destination: &destination,
                identity,
            }];
            let error = rollback_moves(&completed).unwrap_err();
            assert!(error.to_string().contains("was replaced"));
            assert_eq!(fs::read(&destination).unwrap(), b"replacement");
            assert_eq!(fs::read(&retained).unwrap(), b"original");
            assert!(!fs::read_dir(directory.path())
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "Source.MKV"));
        }
    }

    #[test]
    fn obstructed_publication_retains_the_original_or_a_recovery_file() {
        for obstruct_rollback in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let from = directory.path().join("source.mkv");
            let to = directory.path().join("destination.mkv");
            let staging = tempfile::tempdir_in(directory.path()).unwrap();
            let staged = staging.path().join(STAGED_NAME);
            fs::write(&staged, b"original").unwrap();
            fs::write(&to, b"competing destination").unwrap();
            if obstruct_rollback {
                fs::write(&from, b"competing source").unwrap();
            }
            let error = publish_case_change(staging, &from, &to, false).unwrap_err();
            assert_eq!(fs::read(&to).unwrap(), b"competing destination");
            if obstruct_rollback {
                assert!(error.to_string().contains("recoverable file retained"));
                assert_eq!(fs::read(&staged).unwrap(), b"original");
                assert_eq!(fs::read(&from).unwrap(), b"competing source");
            } else {
                assert!(error.to_string().contains("original filename was restored"));
                assert!(!staged.exists());
                assert_eq!(fs::read(&from).unwrap(), b"original");
            }
        }
    }
}
