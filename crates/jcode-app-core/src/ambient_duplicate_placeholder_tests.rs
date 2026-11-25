use super::*;
use crate::memory_graph::MemoryGraph;
use crate::memory_types::MemoryCategory;
use crate::memory::MemoryEntry;

fn memory(id: &str, embedding: Vec<f32>) -> MemoryEntry {
    let mut entry = MemoryEntry::new(MemoryCategory::Fact, id);
    entry.id = id.to_string();
    entry.embedding = Some(embedding);
    entry
}

#[test]
fn duplicates_are_counted_within_the_same_embedding_model() {
    let mut graph = MemoryGraph::new();
    graph.memories.insert(
        "a".into(),
        memory("a", vec![1.0, 0.0]),
    );
    graph.memories.insert(
        "b".into(),
        memory("b", vec![1.0, 0.001]),
    );
    graph.memories.insert(
        "c".into(),
        memory("c", vec![0.0, 1.0]),
    );
    let mut other_model = memory("d", vec![1.0, 0.0]);
    other_model.embedding_model = Some("other-model".into());
    graph.memories.insert("d".into(), other_model);
    let mut inactive = memory("e", vec![1.0, 0.0]);
    inactive.active = false;
    graph.memories.insert("e".into(), inactive);

    let count = super::super::ambient::prompt::count_duplicate_candidates(std::slice::from_ref(&graph));

    assert_eq!(
        count, 1,
        "only the active near-duplicate pair sharing an embedding model counts; \
         inactive and cross-model copies must not"
    );
}
