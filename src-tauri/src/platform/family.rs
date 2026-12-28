//! Whose child a process is, from a list of every pid and its parent: what
//! Linux and a Mac end a download's tree by (D117).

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
