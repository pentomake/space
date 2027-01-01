use crate::IndexPath;

pub enum SearchableListChange {
    Select { index: IndexPath },

    Deselect { index: IndexPath },
}
