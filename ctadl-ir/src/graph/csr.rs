/*!
Compressed sparse row graph.
*/

use crate::graph::{DirectedGraph, Successors};

/// The graph whose node `u` has the successors `succ[start[u]..start[u + 1]]`, so `start` has one
/// more entry than there are nodes. `S` is the storage: borrowed slices or owned vectors.
#[derive(Clone, Debug)]
pub struct Csr<S> {
    start: S,
    succ: S,
}

impl<S: AsRef<[u32]>> Csr<S> {
    pub fn new(start: S, succ: S) -> Self {
        Csr { start, succ }
    }
}

impl Csr<Vec<u32>> {
    /// The graph over the nodes `0..n` with the edges `edges`. Each node's successors keep the
    /// order of its edges.
    pub fn from_edges(n: usize, edges: &[(u32, u32)]) -> Self {
        let mut start = vec![0u32; n + 1];
        for &(from, _) in edges {
            start[from as usize + 1] += 1;
        }
        for v in 0..n {
            start[v + 1] += start[v];
        }
        let mut fill = start.clone();
        let mut succ = vec![0u32; edges.len()];
        for &(from, to) in edges {
            succ[fill[from as usize] as usize] = to;
            fill[from as usize] += 1;
        }
        Csr { start, succ }
    }
}

impl<S: AsRef<[u32]>> DirectedGraph for Csr<S> {
    type Node = u32;
    fn num_nodes(&self) -> usize {
        self.start.as_ref().len() - 1
    }
}

impl<S: AsRef<[u32]>> Successors for Csr<S> {
    fn successors(&self, u: u32) -> impl Iterator<Item = u32> {
        let start = self.start.as_ref();
        self.succ.as_ref()[start[u as usize] as usize..start[u as usize + 1] as usize]
            .iter()
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_edges_groups_successors_by_node() {
        // Node 3 has no edges; node 1's successors keep their edge order.
        let edges = [(1, 2), (0, 1), (2, 0), (1, 0), (2, 2)];
        let g = Csr::from_edges(4, &edges);
        assert_eq!(g.num_nodes(), 4);
        let succs: Vec<Vec<u32>> = (0..4).map(|u| g.successors(u).collect()).collect();
        assert_eq!(succs, vec![vec![1], vec![2, 0], vec![0, 2], vec![]]);

        let borrowed = Csr::new(&g.start[..], &g.succ[..]);
        assert_eq!(
            (0..4)
                .map(|u| borrowed.successors(u).collect())
                .collect::<Vec<Vec<u32>>>(),
            succs
        );
    }
}
