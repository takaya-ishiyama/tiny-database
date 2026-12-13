mod buffer;
mod page;
mod snapshot;
pub use buffer::Metrics;
pub use snapshot::{Row, Snapshot};

use storage::heap_file::RecordId;

const DEMO_ORDER: usize = 3;

enum Node {
    Leaf(LeafNode),
    Internal(InternalNode),
}
pub struct BPlusTree {
    root: Node,
}
struct LeafNode {
    entries: Vec<Entry>,
}
pub struct InternalNode {
    keys: Vec<Vec<u8>>,
    children: Vec<Node>,
}
struct Entry {
    key: Vec<u8>,
    record_id: RecordId,
    tombstone: bool,
}
struct Split {
    separator_key: Vec<u8>,
    right: Node,
}

impl BPlusTree {
    pub fn new() -> Self {
        BPlusTree {
            root: Node::Leaf(LeafNode::new()),
        }
    }
    pub fn insert(&mut self, key: Vec<u8>, record_id: RecordId) {
        self.insert_with_limit(key, record_id, DEMO_ORDER);
    }
    // Keep the original teaching tree tiny, but let a snapshot choose a
    // page-sized fanout once for the entire build.
    fn insert_with_limit(&mut self, key: Vec<u8>, record_id: RecordId, limit: usize) {
        let split = self.root.insert(key, record_id, limit);

        let Some(split) = split else {
            return;
        };

        let left = std::mem::replace(&mut self.root, Node::Leaf(LeafNode::new()));

        self.root = Node::Internal(InternalNode {
            keys: vec![split.separator_key],
            children: vec![left, split.right],
        });
    }
    pub fn get(&self, key: &[u8]) -> Option<RecordId> {
        self.root.get(key)
    }
    pub fn range(&self, start: &[u8], end: &[u8]) -> Vec<(Vec<u8>, RecordId)> {
        let mut results = Vec::new();
        self.root.range(start, end, &mut results);
        results
    }
    pub fn delete(&mut self, key: &[u8]) -> bool {
        self.root.delete(key)
    }
    pub fn check_invariants(&self) -> bool {
        let mut expected_leaf_depth = None;
        self.root
            .check_invariants(0, &mut expected_leaf_depth, None, None)
    }
}
impl Default for BPlusTree {
    fn default() -> Self {
        Self::new()
    }
}

impl Node {
    fn insert(&mut self, key: Vec<u8>, record_id: RecordId, limit: usize) -> Option<Split> {
        match self {
            Node::Leaf(leaf) => {
                leaf.insert(key, record_id);

                if leaf.entries.len() <= limit {
                    return None;
                }

                let (separator_key, right_leaf) = leaf.split();

                Some(Split {
                    separator_key,
                    right: Node::Leaf(right_leaf),
                })
            }
            Node::Internal(internal) => internal.insert(key, record_id, limit),
        }
    }
    fn get(&self, key: &[u8]) -> Option<RecordId> {
        match self {
            Node::Leaf(leaf) => leaf.get(key),
            Node::Internal(internal) => internal.get(key),
        }
    }
    fn range(&self, start: &[u8], end: &[u8], results: &mut Vec<(Vec<u8>, RecordId)>) {
        match self {
            Node::Leaf(leaf) => leaf.range(start, end, results),
            Node::Internal(internal) => internal.range(start, end, results),
        };
    }
    fn delete(&mut self, key: &[u8]) -> bool {
        match self {
            Node::Leaf(leaf) => leaf.delete(key),
            Node::Internal(internal) => internal.delete(key),
        }
    }
    fn check_invariants(
        &self,
        depth: usize,
        expected_leaf_depth: &mut Option<usize>,
        lower_bound: Option<&[u8]>,
        upper_bound: Option<&[u8]>,
    ) -> bool {
        match self {
            Node::Leaf(leaf) => {
                leaf.check_invariants(depth, expected_leaf_depth, lower_bound, upper_bound)
            }
            Node::Internal(internal) => {
                internal.check_invariants(depth, expected_leaf_depth, lower_bound, upper_bound)
            }
        }
    }
}

impl InternalNode {
    fn insert(&mut self, key: Vec<u8>, record_id: RecordId, limit: usize) -> Option<Split> {
        let child_index = self
            .keys
            .partition_point(|separator| separator.as_slice() <= &key);

        let child_split = self.children[child_index].insert(key, record_id, limit);

        let split = child_split?;
        self.keys.insert(child_index, split.separator_key);

        self.children.insert(child_index + 1, split.right);

        if self.keys.len() <= limit {
            return None;
        }

        let (separator_key, right_internal) = self.split();

        Some(Split {
            separator_key,
            right: Node::Internal(right_internal),
        })
    }
    fn get(&self, key: &[u8]) -> Option<RecordId> {
        let child_index = self
            .keys
            .partition_point(|separator| separator.as_slice() <= key);
        self.children[child_index].get(key)
    }
    fn split(&mut self) -> (Vec<u8>, InternalNode) {
        let middle = self.keys.len() / 2;

        let right_keys = self.keys.split_off(middle + 1);
        let separator_key = self.keys.pop().unwrap();
        let right_children = self.children.split_off(middle + 1);

        let right_internal = InternalNode {
            keys: right_keys,
            children: right_children,
        };

        (separator_key, right_internal)
    }
    fn range(&self, start: &[u8], end: &[u8], results: &mut Vec<(Vec<u8>, RecordId)>) {
        if start >= end {
            return;
        }
        let first = self.keys.partition_point(|k| k.as_slice() <= start);
        let last = self.keys.partition_point(|k| k.as_slice() < end);
        for child in &self.children[first..=last] {
            child.range(start, end, results);
        }
    }
    fn delete(&mut self, key: &[u8]) -> bool {
        let child_index = self
            .keys
            .partition_point(|separator| separator.as_slice() <= key);
        self.children[child_index].delete(key)
    }
    fn check_invariants(
        &self,
        depth: usize,
        expected_leaf_depth: &mut Option<usize>,
        lower_bound: Option<&[u8]>,
        upper_bound: Option<&[u8]>,
    ) -> bool {
        let keys_are_sorted = self.keys.windows(2).all(|pair| pair[0] < pair[1]);
        if !keys_are_sorted {
            return false;
        }
        if self.keys.is_empty() || self.keys.len() > DEMO_ORDER {
            return false;
        }
        if self.children.len() != self.keys.len() + 1 {
            return false;
        }

        for (i, child) in self.children.iter().enumerate() {
            let child_lower = if i == 0 {
                lower_bound
            } else {
                Some(self.keys[i - 1].as_slice())
            };
            let child_upper = if i == self.keys.len() {
                upper_bound
            } else {
                Some(self.keys[i].as_slice())
            };
            if !child.check_invariants(depth + 1, expected_leaf_depth, child_lower, child_upper) {
                return false;
            }
        }
        true
    }
}

impl LeafNode {
    fn new() -> Self {
        LeafNode { entries: vec![] }
    }
    fn insert(&mut self, key: Vec<u8>, record_id: RecordId) {
        match self.entries.binary_search_by(|entry| entry.key.cmp(&key)) {
            Ok(index) => {
                self.entries[index].record_id = record_id;
                self.entries[index].tombstone = false;
            }
            Err(index) => {
                let entry = Entry {
                    key,
                    record_id,
                    tombstone: false,
                };
                self.entries.insert(index, entry);
            }
        };
    }
    fn get(&self, key: &[u8]) -> Option<RecordId> {
        match self
            .entries
            .binary_search_by(|entry| entry.key.as_slice().cmp(key))
        {
            Ok(index) => {
                let entry = &self.entries[index];
                if entry.tombstone {
                    None
                } else {
                    Some(entry.record_id)
                }
            }
            Err(_) => None,
        }
    }
    fn split(&mut self) -> (Vec<u8>, LeafNode) {
        let split_point = self.entries.len() / 2;
        let right_entries = self.entries.split_off(split_point);

        let separator_key = right_entries[0].key.clone();
        let right_leaf = LeafNode {
            entries: right_entries,
        };

        (separator_key, right_leaf)
    }
    fn range(&self, start: &[u8], end: &[u8], results: &mut Vec<(Vec<u8>, RecordId)>) {
        for entry in self.entries.iter() {
            if start <= entry.key.as_slice() && entry.key.as_slice() < end {
                if entry.tombstone {
                    continue;
                }
                results.push((entry.key.clone(), entry.record_id));
            }
        }
    }
    fn delete(&mut self, key: &[u8]) -> bool {
        let Ok(index) = self
            .entries
            .binary_search_by(|entry| entry.key.as_slice().cmp(key))
        else {
            return false;
        };
        let entry = &mut self.entries[index];
        if entry.tombstone {
            return false;
        }
        entry.tombstone = true;
        true
    }
    fn check_invariants(
        &self,
        depth: usize,
        expected_leaf_depth: &mut Option<usize>,
        lower_bound: Option<&[u8]>,
        upper_bound: Option<&[u8]>,
    ) -> bool {
        if self.entries.len() > DEMO_ORDER || (depth > 0 && self.entries.len() < 2) {
            return false;
        }
        let keys_are_sorted = self
            .entries
            .windows(2)
            .all(|pair| pair[0].key < pair[1].key);

        if !keys_are_sorted {
            return false;
        }

        if let Some(lower) = lower_bound {
            let has_key_below_lower = self
                .entries
                .iter()
                .any(|entry| entry.key.as_slice() < lower);

            if has_key_below_lower {
                return false;
            }
        }
        if let Some(upper) = upper_bound {
            let has_key_at_or_above_upper = self
                .entries
                .iter()
                .any(|entry| entry.key.as_slice() >= upper);

            if has_key_at_or_above_upper {
                return false;
            }
        }

        match expected_leaf_depth {
            Some(expected) => *expected == depth,
            None => {
                *expected_leaf_depth = Some(depth);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserted_value_can_be_found_by_key() {
        let mut tree = BPlusTree::new();

        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };

        tree.insert(b"name".to_vec(), record_id);
        let found = tree.get(b"name");

        assert_eq!(found, Some(record_id));
    }
    #[test]
    fn multiple_keys_inserted_out_of_order_can_be_found() {
        let mut tree = BPlusTree::new();

        let name_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let age_id = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        let zip_id = RecordId {
            page_id: 0,
            slot_id: 2,
        };

        tree.insert(b"name".to_vec(), name_id);
        tree.insert(b"zip".to_vec(), zip_id);
        tree.insert(b"age".to_vec(), age_id);

        assert_eq!(tree.get(b"name"), Some(name_id));
        assert_eq!(tree.get(b"age"), Some(age_id));
        assert_eq!(tree.get(b"zip"), Some(zip_id));
        assert_eq!(tree.get(b"missing"), None);
    }
    #[test]
    fn entries_are_kept_in_key_order() {
        let mut tree = BPlusTree::new();

        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };

        tree.insert(b"name".to_vec(), record_id);
        tree.insert(b"zip".to_vec(), record_id);
        tree.insert(b"age".to_vec(), record_id);

        let Node::Leaf(leaf) = &tree.root else {
            panic!("root should be a leaf");
        };

        let keys: Vec<&[u8]> = leaf
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        assert_eq!(
            keys,
            vec![b"age".as_slice(), b"name".as_slice(), b"zip".as_slice(),]
        );
    }
    #[test]
    fn inserting_existing_key_replaces_record_id() {
        let mut tree = BPlusTree::new();

        let record_id_1 = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let record_id_2 = RecordId {
            page_id: 0,
            slot_id: 1,
        };

        tree.insert(b"name".to_vec(), record_id_1);
        tree.insert(b"name".to_vec(), record_id_2);

        let Node::Leaf(leaf) = &tree.root else {
            panic!("root should be a leaf");
        };

        let keys: Vec<&[u8]> = leaf
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        assert_eq!(keys, vec![b"name".as_slice()]);
        assert_eq!(tree.get(b"name"), Some(record_id_2));
    }
    #[test]
    fn leaf_split_divides_entries_in_key_order() {
        let mut leaf = LeafNode::new();

        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };

        leaf.insert(b"name".to_vec(), record_id);
        leaf.insert(b"birth".to_vec(), record_id);
        leaf.insert(b"age".to_vec(), record_id);
        leaf.insert(b"address".to_vec(), record_id);

        let (_separator_key, right) = leaf.split();

        let left_keys: Vec<&[u8]> = leaf
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        let right_keys: Vec<&[u8]> = right
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        assert_eq!(left_keys, vec![b"address".as_slice(), b"age".as_slice()]);
        assert_eq!(right_keys, vec![b"birth".as_slice(), b"name".as_slice()]);
    }
    #[test]
    fn inserting_past_leaf_capacity_splits_root() {
        let mut tree = BPlusTree::new();

        let address_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let age_id = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        let birth_id = RecordId {
            page_id: 0,
            slot_id: 2,
        };
        let name_id = RecordId {
            page_id: 0,
            slot_id: 3,
        };

        tree.insert(b"name".to_vec(), name_id);
        tree.insert(b"birth".to_vec(), birth_id);
        tree.insert(b"age".to_vec(), age_id);
        tree.insert(b"address".to_vec(), address_id);

        let Node::Internal(root) = &tree.root else {
            panic!("root should become an internal node after the leaf splits");
        };

        let separator_keys: Vec<&[u8]> = root.keys.iter().map(|key| key.as_slice()).collect();
        assert_eq!(separator_keys, vec![b"birth".as_slice()]);
        assert_eq!(root.children.len(), 2);

        let Node::Leaf(left) = &root.children[0] else {
            panic!("left child should be a leaf");
        };
        let Node::Leaf(right) = &root.children[1] else {
            panic!("right child should be a leaf");
        };

        let left_keys: Vec<&[u8]> = left
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();
        let right_keys: Vec<&[u8]> = right
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        assert_eq!(left_keys, vec![b"address".as_slice(), b"age".as_slice()]);
        assert_eq!(right_keys, vec![b"birth".as_slice(), b"name".as_slice()]);

        assert_eq!(tree.get(b"address"), Some(address_id));
        assert_eq!(tree.get(b"age"), Some(age_id));
        assert_eq!(tree.get(b"birth"), Some(birth_id));
        assert_eq!(tree.get(b"name"), Some(name_id));
    }
    #[test]
    fn inserting_into_internal_root_adds_value_to_correct_leaf() {
        let mut tree = BPlusTree::new();

        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };

        // 4件でセパレート
        tree.insert(b"age".to_vec(), record_id);
        tree.insert(b"birth".to_vec(), record_id);
        tree.insert(b"name".to_vec(), record_id);
        tree.insert(b"zip".to_vec(), record_id);

        assert_eq!(tree.get(b"age"), Some(record_id));
        assert_eq!(tree.get(b"birth"), Some(record_id));
        assert_eq!(tree.get(b"name"), Some(record_id));
        assert_eq!(tree.get(b"zip"), Some(record_id));

        // 5件目以降
        let record_id_2 = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        let record_id_3 = RecordId {
            page_id: 0,
            slot_id: 2,
        };
        tree.insert(b"phone_number".to_vec(), record_id_2);
        tree.insert(b"fizz".to_vec(), record_id_3);

        assert_eq!(tree.get(b"phone_number"), Some(record_id_2));
        assert_eq!(tree.get(b"fizz"), Some(record_id_3));
    }
    #[test]
    fn inserting_past_child_leaf_capacity_splits_child() {
        let mut tree = BPlusTree::new();

        let record_ids = [
            RecordId {
                page_id: 0,
                slot_id: 0,
            },
            RecordId {
                page_id: 0,
                slot_id: 1,
            },
            RecordId {
                page_id: 0,
                slot_id: 2,
            },
            RecordId {
                page_id: 0,
                slot_id: 3,
            },
            RecordId {
                page_id: 0,
                slot_id: 4,
            },
            RecordId {
                page_id: 0,
                slot_id: 5,
            },
        ];

        for (key, record_id) in [b"a", b"b", b"c", b"d", b"e", b"f"]
            .into_iter()
            .zip(record_ids)
        {
            tree.insert(key.to_vec(), record_id);
        }

        let Node::Internal(root) = &tree.root else {
            panic!("root should be an internal node");
        };

        let separator_keys: Vec<&[u8]> = root.keys.iter().map(|key| key.as_slice()).collect();
        assert_eq!(separator_keys, vec![b"c".as_slice(), b"e".as_slice()]);
        assert_eq!(root.children.len(), 3);

        let Node::Leaf(left) = &root.children[0] else {
            panic!("left child should be a leaf");
        };
        let Node::Leaf(middle) = &root.children[1] else {
            panic!("middle child should be a leaf");
        };
        let Node::Leaf(right) = &root.children[2] else {
            panic!("right child should be a leaf");
        };

        let left_keys: Vec<&[u8]> = left
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();
        let middle_keys: Vec<&[u8]> = middle
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();
        let right_keys: Vec<&[u8]> = right
            .entries
            .iter()
            .map(|entry| entry.key.as_slice())
            .collect();

        assert_eq!(left_keys, vec![b"a".as_slice(), b"b".as_slice()]);
        assert_eq!(middle_keys, vec![b"c".as_slice(), b"d".as_slice()]);
        assert_eq!(right_keys, vec![b"e".as_slice(), b"f".as_slice()]);

        for (key, record_id) in [b"a", b"b", b"c", b"d", b"e", b"f"]
            .into_iter()
            .zip(record_ids)
        {
            assert_eq!(tree.get(key), Some(record_id));
        }
    }
    #[test]
    fn inserting_enough_keys_increases_tree_height() {
        let mut tree = BPlusTree::new();

        let record_ids = [RecordId {
            page_id: 0,
            slot_id: 0,
        }; 10];

        for (key, record_id) in [b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h", b"i", b"j"]
            .into_iter()
            .zip(record_ids)
        {
            tree.insert(key.to_vec(), record_id);
        }

        let Node::Internal(root) = &tree.root else {
            panic!("root should be an internal node");
        };

        let separator_keys: Vec<&[u8]> = root.keys.iter().map(|key| key.as_slice()).collect();

        assert_eq!(separator_keys, vec![b"g".as_slice(),]);
        assert_eq!(root.keys.len(), 1);
        assert_eq!(root.children.len(), 2);

        let Node::Internal(left_internal) = &root.children[0] else {
            panic!("left child should be an internal node");
        };

        let Node::Internal(right_internal) = &root.children[1] else {
            panic!("right child should be an internal node");
        };

        let left_keys: Vec<&[u8]> = left_internal
            .keys
            .iter()
            .map(|key| key.as_slice())
            .collect();

        let right_keys: Vec<&[u8]> = right_internal
            .keys
            .iter()
            .map(|key| key.as_slice())
            .collect();

        assert_eq!(left_keys, vec![b"c".as_slice(), b"e".as_slice()]);
        assert_eq!(right_keys, vec![b"i".as_slice()]);

        assert_eq!(left_internal.children.len(), 3);
        assert_eq!(right_internal.children.len(), 2);
    }
    #[test]
    fn all_values_can_be_found_after_internal_node_split() {
        let mut tree = BPlusTree::new();

        let record_id_1 = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let record_id_2 = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        let record_id_3 = RecordId {
            page_id: 0,
            slot_id: 2,
        };
        let record_id_4 = RecordId {
            page_id: 0,
            slot_id: 3,
        };
        let record_id_5 = RecordId {
            page_id: 0,
            slot_id: 4,
        };
        let record_id_6 = RecordId {
            page_id: 0,
            slot_id: 5,
        };
        let record_id_7 = RecordId {
            page_id: 0,
            slot_id: 6,
        };
        let record_id_8 = RecordId {
            page_id: 0,
            slot_id: 7,
        };
        let record_id_9 = RecordId {
            page_id: 0,
            slot_id: 8,
        };
        let record_id_10 = RecordId {
            page_id: 0,
            slot_id: 9,
        };
        let record_ids = [
            record_id_1,
            record_id_2,
            record_id_3,
            record_id_4,
            record_id_5,
            record_id_6,
            record_id_7,
            record_id_8,
            record_id_9,
            record_id_10,
        ];

        for (key, record_id) in [b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h", b"i", b"j"]
            .into_iter()
            .zip(record_ids)
        {
            tree.insert(key.to_vec(), record_id);
        }

        assert_eq!(tree.get(b"a"), Some(record_id_1));
        assert_eq!(tree.get(b"b"), Some(record_id_2));
        assert_eq!(tree.get(b"c"), Some(record_id_3));
        assert_eq!(tree.get(b"d"), Some(record_id_4));
        assert_eq!(tree.get(b"e"), Some(record_id_5));
        assert_eq!(tree.get(b"f"), Some(record_id_6));
        assert_eq!(tree.get(b"g"), Some(record_id_7));
        assert_eq!(tree.get(b"h"), Some(record_id_8));
        assert_eq!(tree.get(b"i"), Some(record_id_9));
        assert_eq!(tree.get(b"j"), Some(record_id_10));
    }

    #[test]
    fn all_values_can_be_found_after_out_of_order_internal_node_split() {
        let mut tree = BPlusTree::new();
        let keys = [b"b", b"a", b"d", b"c", b"f", b"e", b"h", b"g", b"j", b"i"];

        for (slot_id, key) in keys.into_iter().enumerate() {
            tree.insert(
                key.to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                },
            );
        }

        let Node::Internal(root) = &tree.root else {
            panic!("root should be an internal node");
        };
        assert!(matches!(root.children[0], Node::Internal(_)));
        assert!(matches!(root.children[1], Node::Internal(_)));

        for (slot_id, key) in keys.into_iter().enumerate() {
            assert_eq!(
                tree.get(key),
                Some(RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                })
            );
        }
    }
    #[test]
    fn range_returns_values_in_key_order() {
        let mut tree = BPlusTree::new();
        let keys = [b"b", b"a", b"d", b"c", b"f", b"e"];

        for (slot_id, key) in keys.into_iter().enumerate() {
            tree.insert(
                key.to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                },
            );
        }

        let result = tree.range(b"b", b"e");

        let expected = vec![
            (
                b"b".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 0,
                },
            ),
            (
                b"c".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 3,
                },
            ),
            (
                b"d".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 2,
                },
            ),
        ];

        assert_eq!(result, expected);
    }
    #[test]
    fn range_returns_values_across_multiple_tree_levels() {
        let mut tree = BPlusTree::new();

        let keys = [b"b", b"a", b"d", b"c", b"f", b"e", b"h", b"g", b"j", b"i"];

        for (slot_id, key) in keys.into_iter().enumerate() {
            tree.insert(
                key.to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                },
            );
        }

        let result = tree.range(b"c", b"i");

        let expected = vec![
            (
                b"c".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 3,
                },
            ),
            (
                b"d".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 2,
                },
            ),
            (
                b"e".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 5,
                },
            ),
            (
                b"f".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 4,
                },
            ),
            (
                b"g".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 7,
                },
            ),
            (
                b"h".to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: 6,
                },
            ),
        ];

        assert_eq!(result, expected);

        let Node::Internal(root) = &tree.root else {
            panic!("root should be an internal node");
        };

        assert!(matches!(root.children[0], Node::Internal(_)));
        assert!(matches!(root.children[1], Node::Internal(_)));
    }
    #[test]
    fn deleted_key_can_no_longer_be_found() {
        let mut tree = BPlusTree::new();
        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        tree.insert(b"name".to_vec(), record_id);

        assert_eq!(tree.get(b"name"), Some(record_id));

        assert!(tree.delete(b"name"));

        assert_eq!(tree.get(b"name"), None);
    }
    #[test]
    fn reinserting_deleted_key_makes_it_findable_again() {
        let mut tree = BPlusTree::new();
        let record_id_1 = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let record_id_2 = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        tree.insert(b"name".to_vec(), record_id_1);

        assert_eq!(tree.get(b"name"), Some(record_id_1));

        assert!(tree.delete(b"name"));

        assert_eq!(tree.get(b"name"), None);

        tree.insert(b"name".to_vec(), record_id_2);

        assert_eq!(tree.get(b"name"), Some(record_id_2));
    }
    #[test]
    fn deleting_an_already_deleted_key_returns_false() {
        let mut tree = BPlusTree::new();
        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        tree.insert(b"name".to_vec(), record_id);

        assert_eq!(tree.get(b"name"), Some(record_id));

        assert!(tree.delete(b"name"));

        assert_eq!(tree.get(b"name"), None);

        assert!(!tree.delete(b"name"));
    }
    #[test]
    fn range_excludes_deleted_keys() {
        let mut tree = BPlusTree::new();
        let record_id_1 = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        let record_id_2 = RecordId {
            page_id: 0,
            slot_id: 1,
        };
        tree.insert(b"name".to_vec(), record_id_1);
        tree.insert(b"age".to_vec(), record_id_2);

        assert_eq!(tree.get(b"name"), Some(record_id_1));
        assert_eq!(tree.get(b"age"), Some(record_id_2));

        assert!(tree.delete(b"name"));

        assert_eq!(tree.get(b"name"), None);

        let result = tree.range(b"a", b"z");

        let expected = vec![(
            b"age".to_vec(),
            RecordId {
                page_id: 0,
                slot_id: 1,
            },
        )];

        assert_eq!(result, expected);
    }
    #[test]
    fn tree_invariants_hold_after_many_insertions() {
        let mut tree = BPlusTree::new();
        let mut random_state = 0x5EED_u64;

        for insertion_index in 0..1_000 {
            random_state = random_state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);

            tree.insert(
                random_state.to_be_bytes().to_vec(),
                RecordId {
                    page_id: insertion_index,
                    slot_id: 0,
                },
            );
        }

        assert!(tree.check_invariants());
    }
    #[test]
    fn check_invariants_rejects_unsorted_leaf_keys() {
        let mut tree = BPlusTree::new();
        let record_id = RecordId {
            page_id: 0,
            slot_id: 0,
        };
        tree.insert(b"name".to_vec(), record_id);
        tree.insert(b"age".to_vec(), record_id);
        tree.insert(b"fizz".to_vec(), record_id);

        let Node::Leaf(leaf) = &mut tree.root else {
            panic!("root should be a leaf");
        };
        leaf.entries.swap(0, 1);

        assert!(!tree.check_invariants());
    }
    #[test]
    fn check_invariants_rejects_unsorted_internal_keys() {
        let mut tree = BPlusTree::new();
        let keys = [b"b", b"a", b"d", b"c", b"f", b"e"];

        for (slot_id, key) in keys.into_iter().enumerate() {
            tree.insert(
                key.to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                },
            );
        }

        let Node::Internal(root) = &mut tree.root else {
            panic!("root should be an internal node");
        };
        root.keys.swap(0, 1);

        assert!(!tree.check_invariants());
    }
    #[test]
    fn check_invariants_rejects_key_outside_child_range() {
        let mut tree = BPlusTree::new();
        let keys = [b"b", b"a", b"d", b"c", b"f", b"e"];

        for (slot_id, key) in keys.into_iter().enumerate() {
            tree.insert(
                key.to_vec(),
                RecordId {
                    page_id: 0,
                    slot_id: slot_id as u16,
                },
            );
        }

        let Node::Internal(root) = &mut tree.root else {
            panic!("root should be an internal node");
        };

        // root単体ではキーはソートされているが、子ノードの範囲外のキーを持つように変更する
        root.keys[1] = b"z".to_vec();

        assert!(!tree.check_invariants());
    }
}
