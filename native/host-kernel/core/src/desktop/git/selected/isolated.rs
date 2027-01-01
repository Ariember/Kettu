//! A partial commit cannot name a path that is now a directory, or two
//! spellings of the same Windows file. Build the selected tree from HEAD,
//! then synchronize only those exact index entries after a successful commit.

use super::super::{WritePlan, is_oid};
use super::{
    ExecutionPlan, OPERATION_RESTRICTED, PorcelainState, SelectedNonDeleted, is_regular_mode,
};

fn step(args: &[&str]) -> WritePlan {
    WritePlan {
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        stdin: None,
    }
}

pub(super) fn plan(
    msg: &str,
    paths: &[&str],
    selected: &SelectedNonDeleted<'_>,
    porcelain: &PorcelainState<'_>,
) -> Result<ExecutionPlan, &'static str> {
    let removed: Vec<_> = paths
        .iter()
        .copied()
        .filter(|path| !selected.exact.contains(path))
        .collect();
    if removed.is_empty() {
        return Err(OPERATION_RESTRICTED);
    }
    let mut seed = vec![step(&["read-tree", "HEAD"])];
    let mut sync = Vec::new();
    let mut remove = vec!["update-index", "--force-remove", "--"];
    remove.extend(removed);
    seed.push(step(&remove));
    sync.push(step(&remove));

    if !selected.list.is_empty() {
        let mut add = vec!["update-index", "--add", "--remove", "--replace"];
        // Restore the staged mode first. Windows does not expose the
        // executable bit when Git re-hashes the working tree.
        for &path in &selected.list {
            let known = porcelain
                .renames
                .get(path)
                .and_then(|r| *r)
                .map(|r| (r.mi, r.index_oid))
                .or_else(|| {
                    porcelain
                        .ordinary
                        .get(path)
                        .and_then(|r| *r)
                        .map(|r| (r.mi, r.index_oid))
                });
            if let Some((mode, oid)) = known {
                if !is_regular_mode(mode) || !is_oid(oid) {
                    return Err(OPERATION_RESTRICTED);
                }
                add.extend(["--cacheinfo", mode, oid, path]);
            }
        }
        add.push("--");
        add.extend_from_slice(&selected.list);
        seed.push(step(&add));
        let mut reset = vec!["reset", "--quiet", "HEAD", "--"];
        reset.extend_from_slice(&selected.list);
        sync.push(step(&reset));
    }

    let mut commit = step(&["commit", "-F", "-"]);
    commit.stdin = Some(msg.as_bytes().to_vec());
    Ok(ExecutionPlan::Isolated { seed, commit, sync })
}
