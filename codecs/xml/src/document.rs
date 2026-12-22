//! Read-only navigation of validated XML documents.
use crate::{DecodeError, Element, Event, Limits, Name, Reader};
use alloc::{borrow::Cow, vec::Vec};

/// An indexed document borrowing its source data. Parsing validates the suffix.
#[derive(Debug)]
pub struct Document<'a> {
    /// Preorder storage avoids recursive construction and destruction.
    nodes: Vec<Node<'a>>,
}

/// One element and the indices of its immediate children.
#[derive(Debug)]
struct Node<'a> {
    /// Resolved start tag.
    element: Element<'a>,

    /// Direct children, excluding comments and processing instructions.
    children: Vec<usize>,

    /// Concatenated character data.
    text: Cow<'a, str>,
}

/// A lightweight view into a document.
#[derive(Debug, Clone, Copy)]
pub struct NodeRef<'d, 'a> {
    /// Shared arena.
    document: &'d Document<'a>,

    /// Current node.
    node: &'d Node<'a>,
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
                    let index = nodes.len();
                    if let Some(&parent) = stack.last() {
                        nodes[parent].children.push(index);
                    }
                    stack.push(index);
                    nodes.push(Node {
                        element,
                        children: Vec::new(),
                        text: Cow::Borrowed(""),
                    });
                }
                Event::End(_) => {
                    stack.pop();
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
        NodeRef {
            document: self,
            node: &self.nodes[0],
        }
    }
}
impl<'d> NodeRef<'d, '_> {
    /// Expanded element name.
    #[must_use]
    pub fn name(self) -> Name<'d> {
        self.node.element.name()
    }
    /// Direct child elements in document order.
    pub fn children(self) -> impl Iterator<Item = Self> + 'd {
        self.node.children.iter().map(move |&i| Self {
            document: self.document,
            node: &self.document.nodes[i],
        })
    }
    /// Direct matches by expanded name.
    pub fn children_named<'n>(self, name: impl Into<Name<'n>>) -> impl Iterator<Item = Self> {
        let name = name.into();
        self.children().filter(move |n| n.name() == name)
    }
    /// First matching child.
    #[must_use]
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
    pub fn child<'n>(self, name: impl Into<Name<'n>>) -> Result<Self, DecodeError> {
        self.find_child(name).ok_or(DecodeError::Missing)
    }
    /// Optional attribute by expanded name.
    #[must_use]
    pub fn find_attribute<'n>(self, name: impl Into<Name<'n>>) -> Option<&'d str> {
        self.node.element.attribute(name)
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
        if self.node.children.is_empty() {
            Ok(&self.node.text)
        } else {
            Err(DecodeError::Unexpected)
        }
    }
}
