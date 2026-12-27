//! Only a Rust edit that changes the referenced asset names needs the JS compiler.
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

fn files_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            files.extend(files_in(&entry.path())?);
        } else {
            files.push(entry.path());
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn references(src: &Path, target: &str, visual: bool) -> io::Result<Vec<u8>> {
    let mut icons = BTreeSet::new();
    let mut settings = BTreeSet::new();
    let mut colors = BTreeSet::new();
    for path in files_in(src)? {
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = fs::read_to_string(path)?;
        for (end, _) in source.match_indices("Icon\"") {
            if let Some((_, prefix)) = source[..end].rsplit_once('"')
                && prefix.len() >= 2
                && prefix.as_bytes()[0].is_ascii_uppercase()
                && prefix.bytes().all(|c| c.is_ascii_alphanumeric())
            {
                icons.insert(format!("{prefix}Icon"));
            }
        }
        for (method, keys) in [(".setting(", &mut settings), (".c(", &mut colors)] {
            for (start, _) in source.match_indices(method) {
                let call = &source[start + method.len()..];
                if let Some(literal) = call.trim_start().strip_prefix('"')
                    && let Some((key, _)) = literal.split_once('"')
                    && !key.is_empty()
                {
                    keys.insert(key.to_owned());
                }
            }
        }
    }
    let manifest = serde_json::json!({
        "icons": icons,
        "settings": settings,
        "colors": colors,
        "target": target,
        "visual": visual,
    });
    Ok(serde_json::to_vec(&manifest)?)
}

type Cache = ([u8; 32], BTreeSet<PathBuf>);

fn fingerprint(
    out: &Path,
    manifest: &[u8],
    inputs: &[PathBuf],
    tracked: &BTreeSet<PathBuf>,
) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    // Vite dependencies and generated files are absolute, including in copied target directories.
    hash.update(serde_json::to_vec(&(std::env::current_dir()?, out))?);
    hash.update(manifest);
    for path in inputs.iter().chain(tracked) {
        let name = path.as_os_str().as_encoded_bytes();
        hash.update(name.len().to_le_bytes());
        hash.update(name);
        let data = fs::read(path)?;
        hash.update(data.len().to_le_bytes());
        hash.update(data);
    }
    Ok(hash.finalize().into())
}

pub fn generate(
    out: &Path,
    manifest: &[u8],
    inputs: &[PathBuf],
    compile: impl FnOnce(&Path, &Path) -> io::Result<BTreeSet<PathBuf>>,
) -> io::Result<BTreeSet<PathBuf>> {
    let mut files = Vec::new();
    for path in inputs {
        if path.is_dir() {
            files.extend(files_in(path)?);
        } else {
            files.push(path.clone());
        }
    }
    let cache = out.join("asset-cache.json");
    if cache.try_exists()? {
        if let Ok((expected, tracked)) = serde_json::from_slice::<Cache>(&fs::read(&cache)?) {
            match fingerprint(out, manifest, &files, &tracked) {
                Ok(hash) if hash == expected => return Ok(tracked),
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        fs::remove_file(&cache)?;
    }

    // A failed compiler must leave neither a valid stamp nor partially published files.
    let staging = out.join("assets.pending");
    if staging.try_exists()? {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir(&staging)?;
    let refs = out.join("asset-references.json");
    fs::write(&refs, manifest)?;
    let started = SystemTime::now();
    let imports = compile(&staging, &refs)?;
    let mut tracked = imports.clone();
    for entry in fs::read_dir(&staging)? {
        let entry = entry?;
        let path = out.join(entry.file_name());
        let bytes = fs::read(entry.path())?;
        if !path.try_exists()? || fs::read(&path)? != bytes {
            // Preserve the executable mode of the unbundled WebKit helper.
            fs::copy(entry.path(), &path)?;
        }
        tracked.insert(path);
    }
    fs::remove_dir_all(&staging)?;
    let hash = fingerprint(out, manifest, &files, &tracked)?;
    // A save during compilation must not stamp the previous output with the new input.
    for input in files.iter().chain(&imports) {
        if fs::metadata(input)?.modified()? > started {
            return Ok(tracked);
        }
    }
    fs::write(cache, serde_json::to_vec(&(hash, &tracked))?)?;
    Ok(tracked)
}
