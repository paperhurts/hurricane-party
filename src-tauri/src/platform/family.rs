//! What Linux and a Mac do alike: end a download's tree by whose child each
//! process is (D117), and take a file's name from the folder that lists it.

use std::path::Path;

/// `pid` and everything it started, parents before children.
pub fn descendants(pid: u32, table: &[(u32, u32)]) -> Vec<u32> {
    let mut tree = vec![pid];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        tree.extend(
            table
                .iter()
                .filter(|(p, pp)| *pp == parent && !tree.contains(p))
                .map(|(p, _)| *p)
                .collect::<Vec<_>>(),
        );
        i += 1;
    }
    tree
}

/// Whether each folder on the way from `root` down lists the name `rel` has
/// there, letter for letter.
pub fn as_spelled(root: &Path, rel: &Path) -> bool {
    let mut at = root.to_path_buf();
    rel.components().all(|part| {
        let listed = std::fs::read_dir(&at).is_ok_and(|names| {
            names
                .flatten()
                .any(|entry| entry.file_name() == part.as_os_str())
        });
        at.push(part);
        listed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_is_every_descendant_and_nothing_else() {
        let t = [(10, 1), (11, 10), (12, 11), (13, 10), (20, 1), (21, 20)];
        let mut d = descendants(10, &t);
        d.sort();
        assert_eq!(d, vec![10, 11, 12, 13]);
    }
}
