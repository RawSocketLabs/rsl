//! Read-only navigation of validated XML documents.
use crate::{DecodeError, Element, Event, Limits, Name, Reader};
use alloc::{borrow::Cow, vec::Vec};

/// An indexed document borrowing its source data. Parsing validates the suffix.
#[derive(Debug)]
pub struct Document<'a> {
    /// Preorder storage avoids recursive construction and destruction.
    nodes: Vec<Node<'a>>,
}

/// One element in preorder. Its subtree occupies a contiguous slice.
#[derive(Debug)]
struct Node<'a> {
    /// Resolved start tag.
    element: Element<'a>,

    /// Number of nodes in this subtree, including this element.
    subtree_len: usize,

    /// Concatenated character data.
    text: Cow<'a, str>,
}

/// A lightweight view into a document.
#[derive(Debug, Clone, Copy)]
pub struct NodeRef<'d, 'a> {
    /// This element followed by all its descendants in preorder.
    nodes: &'d [Node<'a>],
}
impl<'a> Document<'a> {
    /// Parse a complete document.
    /// # Errors
    /// Rejects invalid or oversized input.
    pub fn parse(input: &'a [u8]) -> Result<Self, DecodeError> {
        Self::with_limits(input, Limits::default())
    }
    /// Parse with explicit resource bounds.
    /// # Errors
    /// Rejects invalid or oversized input.
    pub fn with_limits(input: &'a [u8], limits: Limits) -> Result<Self, DecodeError> {
        let mut reader = Reader::with_limits(input, limits);
        let mut nodes: Vec<Node<'a>> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        while let Some(event) = reader.next_event()? {
            match event {
                Event::Start(element) => {
                    if let Some((text, _)) = reader.simple_text()? {
                        nodes.push(Node {
                            element,
                            subtree_len: 1,
                            text,
                        });
                        continue;
                    }
                    stack.push(nodes.len());
                    nodes.push(Node {
                        element,
                        subtree_len: 1,
                        text: Cow::Borrowed(""),
                    });
                }
                Event::End(_) => {
                    let index = stack.pop().ok_or(DecodeError::Unexpected)?;
                    nodes[index].subtree_len = nodes.len() - index;
                }
                Event::Text(value) | Event::CData(value) => {
                    if let Some(&i) = stack.last() {
                        let text = &mut nodes[i].text;
                        if text.is_empty() {
                            *text = value;
                        } else {
                            text.to_mut().push_str(&value);
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(Self { nodes })
    }
    /// The unique document element.
    #[must_use]
    pub fn root(&self) -> NodeRef<'_, 'a> {
        NodeRef { nodes: &self.nodes }
    }
}
impl<'d> NodeRef<'d, '_> {
    /// Expanded element name.
    #[must_use]
    pub fn name(self) -> Name<'d> {
        self.nodes[0].element.name()
    }
    /// Direct child elements in document order.
    #[inline]
    pub fn children(self) -> impl Iterator<Item = Self> + 'd {
        let mut rest = &self.nodes[1..];
        core::iter::from_fn(move || {
            let (nodes, tail) = rest.split_at(rest.first()?.subtree_len);
            rest = tail;
            Some(Self { nodes })
        })
    }
    /// Direct matches by expanded name.
    #[inline]
    pub fn children_named<'n>(self, name: impl Into<Name<'n>>) -> impl Iterator<Item = Self> {
        let name = name.into();
        self.children().filter(move |n| {
            // Most siblings share a namespace. Reject a different field first.
            let child = n.name();
            child.local == name.local && child.namespace == name.namespace
        })
    }
    /// First matching child.
    #[must_use]
    #[inline]
    pub fn find_child<'n>(self, name: impl Into<Name<'n>>) -> Option<Self> {
        self.children_named(name).next()
    }
    /// First matching child, ignoring namespace explicitly.
    #[must_use]
    pub fn find_child_local(self, local: &str) -> Option<Self> {
        self.children().find(|n| n.name().local == local)
    }
    /// Require a matching child.
    /// # Errors
    /// Reports a missing child.
    #[inline]
    pub fn child<'n>(self, name: impl Into<Name<'n>>) -> Result<Self, DecodeError> {
        self.find_child(name).ok_or(DecodeError::Missing)
    }
    /// Optional attribute by expanded name.
    #[must_use]
    pub fn find_attribute<'n>(self, name: impl Into<Name<'n>>) -> Option<&'d str> {
        self.nodes[0].element.attribute(name)
    }
    /// Require a matching attribute.
    /// # Errors
    /// Reports a missing attribute.
    pub fn attribute<'n>(self, name: impl Into<Name<'n>>) -> Result<&'d str, DecodeError> {
        self.find_attribute(name).ok_or(DecodeError::Missing)
    }
    /// Concatenated normalized text and CDATA.
    /// # Errors
    /// Rejects nested elements to avoid silently discarding content.
    pub fn text(self) -> Result<&'d str, DecodeError> {
        if self.nodes.len() == 1 {
            Ok(&self.nodes[0].text)
        } else {
            Err(DecodeError::Unexpected)
        }
    }
}
