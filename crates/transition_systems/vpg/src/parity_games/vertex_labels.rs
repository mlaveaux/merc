use crate::VertexIndex;

/// Stores the vertex labels of a [crate::ParityGame], either one label for
/// every vertex or none at all. The unit type stores no vertex labels.
pub trait VertexLabels {
    /// The label of a single vertex, borrowed from the storage.
    type Label<'a>
    where
        Self: 'a;

    /// Returns the label of the given vertex, or `None` if there are no vertex labels.
    fn get(&self, vertex: VertexIndex) -> Option<Self::Label<'_>>;

    /// Returns the number of stored vertex labels.
    fn len(&self) -> usize;

    /// Returns true iff no vertex labels are stored.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl VertexLabels for () {
    type Label<'a> = ();

    fn get(&self, _vertex: VertexIndex) -> Option<()> {
        None
    }

    fn len(&self) -> usize {
        0
    }
}

/// One label per vertex, indexed by the vertex.
impl<T> VertexLabels for Vec<T> {
    type Label<'a>
        = &'a T
    where
        T: 'a;

    fn get(&self, vertex: VertexIndex) -> Option<&T> {
        self.as_slice().get(*vertex)
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }
}
