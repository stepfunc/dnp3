// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::index_list::IndexListIter;
use crate::app::parse::parser::{HeaderCollection, HeaderIterator};
use crate::app::{FunctionCode, Iin2};
use crate::outstation::database::EventClass;
use crate::outstation::target::{AssignClassHeader, AssignClassTarget, Selector};
use crate::outstation::{PointIndices, PointType};

/// A point header of an ASSIGN_CLASS request, with the class of its assignment set
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Assignment {
    pub(crate) point_type: PointType,
    pub(crate) indices: PointIndices,
    pub(crate) class: Option<EventClass>,
}

/// The point headers of an ASSIGN_CLASS request in order, each with the class of the assignment
/// set it belongs to, or the error of a header that isn't a valid assignment
///
/// A class header starts an assignment set (IEEE 1815-2012 4.4.14). A point header before any
/// class header assigns its points to no class (TB2021-001), which also removes them from class
/// 0 and isn't supported: it's an error, IIN2.2. An index list is one assignment of a single
/// point for each of its indices, in order, repeated ones included. An output command header
/// (g12v0, g41v0) in a set is no assignment, since the outstation reports no output command
/// events, and before any class header it's the same error as a point header.
pub(crate) struct Assignments<'a> {
    headers: HeaderIterator<'a>,
    selector: Selector,
    class: Option<Option<EventClass>>,
    /// the assignments left in the last index list
    list: Option<ListAssignments<'a>>,
}

impl<'a> Assignments<'a> {
    pub(crate) fn new(headers: &HeaderCollection<'a>) -> Self {
        Self {
            headers: headers.iter(),
            selector: Selector::new(FunctionCode::AssignClass),
            class: None,
            list: None,
        }
    }
}

impl Iterator for Assignments<'_> {
    type Item = Result<Assignment, Iin2>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(assignment) = self.list.as_mut().and_then(Iterator::next) {
                return Some(Ok(assignment));
            }
            let header = self.headers.next()?;
            match (
                self.selector.select::<AssignClassTarget>(header),
                self.class,
            ) {
                (Ok(AssignClassHeader::Class(class)), _) => self.class = Some(class),
                (Ok(AssignClassHeader::Points(point_type, indices)), Some(class)) => {
                    return Some(Ok(Assignment {
                        point_type,
                        indices,
                        class,
                    }));
                }
                (Ok(AssignClassHeader::List(point_type, list)), Some(class)) => {
                    self.list = Some(ListAssignments {
                        point_type,
                        class,
                        indices: list.iter(),
                    });
                }
                (Ok(AssignClassHeader::Commands), Some(_)) => {}
                (
                    Ok(
                        AssignClassHeader::Points(..)
                        | AssignClassHeader::List(..)
                        | AssignClassHeader::Commands,
                    ),
                    None,
                ) => {
                    warn!(
                        "ASSIGN_CLASS to no class, a header before any class header, isn't supported"
                    );
                    return Some(Err(Iin2::PARAMETER_ERROR));
                }
                (Err(err), _) => {
                    self.selector.log();
                    return Some(Err(err));
                }
            }
        }
    }
}

/// The assignments of an index list's points, one point each
struct ListAssignments<'a> {
    point_type: PointType,
    class: Option<EventClass>,
    indices: IndexListIter<'a>,
}

impl Iterator for ListAssignments<'_> {
    type Item = Assignment;

    fn next(&mut self) -> Option<Assignment> {
        let index = self.indices.next()?;
        Some(Assignment {
            point_type: self.point_type,
            indices: PointIndices::Range(index, index),
            class: self.class,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::parse::options::ParseOptions;

    const CLASS_2: Option<EventClass> = Some(EventClass::Class2);

    fn assignments(objects: &[u8]) -> Vec<Result<Assignment, Iin2>> {
        let headers =
            HeaderCollection::parse(ParseOptions::default(), FunctionCode::AssignClass, objects)
                .unwrap();
        Assignments::new(&headers).collect()
    }

    fn assignment(
        point_type: PointType,
        indices: PointIndices,
        class: Option<EventClass>,
    ) -> Result<Assignment, Iin2> {
        Ok(Assignment {
            point_type,
            indices,
            class,
        })
    }

    #[test]
    fn each_point_header_takes_the_class_of_its_set() {
        // an empty set first, then class 2 for two headers, an empty set, no events for one, and
        // a last empty set
        let objects = [
            60, 2, 6, 60, 3, 6, 1, 0, 6, 30, 0, 0, 1, 2, 60, 2, 6, 60, 1, 6, 20, 0, 1, 0, 0, 9, 0,
            60, 4, 6,
        ];
        assert_eq!(
            assignments(&objects),
            [
                assignment(PointType::BinaryInput, PointIndices::All, CLASS_2),
                assignment(PointType::AnalogInput, PointIndices::Range(1, 2), CLASS_2),
                assignment(PointType::Counter, PointIndices::Range(0, 9), None),
            ]
        );
    }

    #[test]
    fn every_point_type_of_table_4_12_that_has_events() {
        let types = [
            (1, PointType::BinaryInput),
            (3, PointType::DoubleBitBinaryInput),
            (10, PointType::BinaryOutputStatus),
            (20, PointType::Counter),
            (21, PointType::FrozenCounter),
            (30, PointType::AnalogInput),
            (40, PointType::AnalogOutputStatus),
            (110, PointType::OctetString),
        ];
        for (group, point_type) in types {
            assert_eq!(
                assignments(&[60, 3, 6, group, 0, 6]),
                [assignment(point_type, PointIndices::All, CLASS_2)],
                "group {group}"
            );
        }
    }

    /// A g110v0 range names octet strings by index with the default parse options, and takes
    /// only its own bytes. Catches it parsed as values, which those options refuse, and the bytes
    /// taken garbling the header after it
    #[test]
    fn octet_string_ranges_name_indices() {
        // class 2, g110v0 4 to 5, all binary inputs
        let objects = [60, 3, 6, 110, 0, 0x00, 4, 5, 1, 0, 6];
        assert_eq!(
            assignments(&objects),
            [
                assignment(PointType::OctetString, PointIndices::Range(4, 5), CLASS_2),
                assignment(PointType::BinaryInput, PointIndices::All, CLASS_2),
            ]
        );
    }

    /// An index list is one assignment of a single point for each index, in order and repeated
    /// ones included, and the headers after it are still read, an empty list included. Catches
    /// the list reported as one assignment, deduplicated or reordered, and the iteration ending
    /// at an empty list or after a list
    #[test]
    fn an_index_list_assigns_each_listed_point_in_order() {
        // class 2, g1v0 one-byte list of 3, 1, 3, g30v0 empty two-byte list, g30v0 two-byte list
        // of 258, class 3, all binary inputs
        let objects = [
            60, 3, 6, 1, 0, 0x17, 3, 3, 1, 3, 30, 0, 0x28, 0, 0, 30, 0, 0x28, 1, 0, 2, 1, 60, 4, 6,
            1, 0, 6,
        ];
        let binary = |index| {
            assignment(
                PointType::BinaryInput,
                PointIndices::Range(index, index),
                CLASS_2,
            )
        };
        assert_eq!(
            assignments(&objects),
            [
                binary(3),
                binary(1),
                binary(3),
                assignment(
                    PointType::AnalogInput,
                    PointIndices::Range(258, 258),
                    CLASS_2
                ),
                assignment(
                    PointType::BinaryInput,
                    PointIndices::All,
                    Some(EventClass::Class3)
                ),
            ]
        );
    }

    #[test]
    fn points_before_any_class_header_are_an_error() {
        assert_eq!(
            assignments(&[1, 0, 6, 60, 2, 6]),
            [Err(Iin2::PARAMETER_ERROR)]
        );
        // g1v0, one-byte list of index 0
        assert_eq!(
            assignments(&[1, 0, 0x17, 1, 0, 60, 2, 6]),
            [Err(Iin2::PARAMETER_ERROR)]
        );
    }

    /// Output command headers in a set assign nothing, and the headers after them are still
    /// read. Catches a command header reported as an assignment or an error, and the iteration
    /// ending at it
    #[test]
    fn output_commands_in_a_set_are_skipped() {
        // class 2, g12v0 all objects, g41v0 two-byte range 0 to 3, g1v0 all objects
        let objects = [60, 3, 6, 12, 0, 6, 41, 0, 0x01, 0, 0, 3, 0, 1, 0, 6];
        assert_eq!(
            assignments(&objects),
            [assignment(
                PointType::BinaryInput,
                PointIndices::All,
                CLASS_2
            )]
        );
    }

    /// Catches an output command header before any class header skipped like one in a set
    #[test]
    fn output_commands_before_any_class_header_are_an_error() {
        assert_eq!(
            assignments(&[12, 0, 6, 60, 2, 6]),
            [Err(Iin2::PARAMETER_ERROR)]
        );
        // g41v0, one-byte range 0 to 3
        assert_eq!(
            assignments(&[41, 0, 0x00, 0, 3, 60, 2, 6]),
            [Err(Iin2::PARAMETER_ERROR)]
        );
    }

    #[test]
    fn headers_assign_class_does_not_support_are_errors() {
        // binary input events, and the static variation with data
        assert_eq!(
            assignments(&[60, 2, 6, 2, 0, 6]),
            [Err(Iin2::OBJECT_UNKNOWN)]
        );
        assert_eq!(
            assignments(&[60, 2, 6, 1, 2, 6]),
            [Err(Iin2::OBJECT_UNKNOWN)]
        );
    }
}
