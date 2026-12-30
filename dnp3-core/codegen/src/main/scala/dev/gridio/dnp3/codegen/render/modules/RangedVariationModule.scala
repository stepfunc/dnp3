// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.groups.{AllAttributesRequest, Group10Var1, Group110AnyVar, Group1Var1, Group80Var1, SpecificAttribute}
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

object RangedVariationModule extends Module {

  override def lines(implicit indent: Indentation) : Iterator[String] = {
      "use crate::app::variations::*;".eol ++
      "use crate::app::QualifierCode;".eol ++
      "use crate::app::parse::range::{RangedSequence, Range};".eol ++
      "use crate::app::parse::parser::*;".eol ++
      "use crate::app::parse::bytes::*;".eol ++
      "use crate::app::parse::bit::{BitSequence, DoubleBitSequence};".eol ++
      "use crate::app::ObjectParseError;".eol ++
      "use crate::app::parse::options::ParseOptions;".eol ++
      space ++
      "use scursor::ReadCursor;".eol ++
      space ++
      rangedVariationEnumDefinition ++
      space ++
      rangedVariationEnumImpl
  }

  private def rangedVariationEnumDefinition(implicit indent: Indentation) : Iterator[String] = {

    def getVarDefinition(v: Variation) : Iterator[String] = {
      v match {
        case _ : SingleBitField => s"${v.name}(BitSequence<'a>),".eol
        case _ : DoubleBitField => s"${v.name}(DoubleBitSequence<'a>),".eol
        case _ : FixedSize => s"${v.name}(RangedSequence<'a, ${v.name}>),".eol
        case _ : SizedByVariation if v.parent.groupType.isStatic =>  {
          s"${v.parent.name}VarX(u8, RangedBytesSequence<'a>),".eol
        }
        case SpecificAttribute => s"${v.parent.name}(crate::app::attr::AttrSequence<'a>),".eol
      }
    }

    "#[derive(Debug, PartialEq)]".eol ++
      bracket("pub(crate) enum RangedVariation<'a>") {
        withObjects.iterator.flatMap(v =>  commented(v.fullDesc).eol ++ getVarDefinition(v))
      }

  }

  private def rangedVariationEnumImpl(implicit indent: Indentation) : Iterator[String] = {

    def getNonReadMatcher(v: Variation): Iterator[String] = v match {
      case _ : SingleBitField =>  {
        s"Variation::${v.name} => Ok(RangedVariation::${v.name}(BitSequence::parse(range, cursor)?)),".eol
      }

      case _ : DoubleBitField =>  {
        s"Variation::${v.name} => Ok(RangedVariation::${v.name}(DoubleBitSequence::parse(range, cursor)?)),".eol
      }

      case v : SizedByVariation => {
        bracketComma(s"Variation::${v.parent.name}(x) =>") {
          s"Ok(RangedVariation::${v.parent.name}VarX(x, RangedBytesSequence::parse(options, x, range, cursor)?))".eol
        }
      }
      case SpecificAttribute => {
        s"Variation::${v.parent.name}(var) => Ok(RangedVariation::${v.parent.name}(crate::app::attr::AttrSequence::parse_from_range(var, range, cursor)?)),".eol
      }
      case _ : FixedSize => s"Variation::${v.name} => Ok(RangedVariation::${v.name}(RangedSequence::parse(range, cursor)?)),".eol
    }

    def getVariationMatcher(v: Variation): Iterator[String] = v match {
      case SpecificAttribute => s"RangedVariation::${v.parent.name}(attr) => attr.variation(),".eol
      case _ : SizedByVariation => s"RangedVariation::${v.parent.name}VarX(x, _) => Variation::${v.parent.name}(*x),".eol
      case _ => s"RangedVariation::${v.name}(_) => Variation::${v.name},".eol
    }

    def getFmtMatcher(v: Variation): Iterator[String] = {
      v match {
        case SpecificAttribute => s"RangedVariation::${v.parent.name}(x) => x.format(f),".eol
        case _ : SizedByVariation => {
          s"RangedVariation::${v.parent.name}VarX(_, seq) => format_indexed_items(f, seq.iter().map(|(x, i)| (Bytes::new(x), i))),".eol
        }

        case _ => s"RangedVariation::${v.name}(seq) => format_indexed_items(f, seq.iter()),".eol
      }
    }

    bracket("impl<'a> RangedVariation<'a>") {
      "/// true if a range header of the variation names points or attributes and carries no objects".eol ++
      bracket("pub(crate) fn has_no_objects(v: Variation) -> bool") {
        "matches!(".eol ++ indent {
          "v,".eol ++ withoutObjects.iterator.zipWithIndex.map { case (v, i) =>
            if (i == 0) s"Variation::${v.name}" else s"| Variation::${v.name}"
          }
        } ++ ")".eol
      } ++ space ++
      bracket("pub(crate) fn parse_non_read(v: Variation, qualifier: QualifierCode, range: Range, options: ParseOptions, cursor: &mut ReadCursor<'a>) -> Result<RangedVariation<'a>, ObjectParseError>") {
        bracket("match v") {
          withObjects.flatMap(getNonReadMatcher).iterator ++ "_ => Err(ObjectParseError::InvalidQualifierForVariation(v, qualifier)),".eol
        }
      } ++ space ++
        bracket("pub(crate) fn variation(&self) -> Variation") {
          bracket("match self") {
            withObjects.flatMap(getVariationMatcher).iterator
          }
        } ++ space ++
        bracket("pub(crate) fn format_objects(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result") {
          bracket("match self") {
            withObjects.flatMap(getFmtMatcher).iterator
          }
        }

    }
  }

  def extractionImpl(implicit indent: Indentation): Iterator[String] = {
    def getMeasName(v: Variation): String = {
      v.parent.groupType match {
        case GroupType.StaticBinary => "binary_input"
        case GroupType.StaticDoubleBinary => "double_bit_binary_input"
        case GroupType.StaticBinaryOutputStatus => "binary_output_status"
        case GroupType.StaticAnalog => "analog_input"
        case GroupType.StaticFrozenAnalog => "frozen_analog_input"
        case GroupType.StaticAnalogOutputStatus => "analog_output_status"
        case GroupType.StaticCounter => "counter"
        case GroupType.StaticFrozenCounter => "frozen_counter"
        case GroupType.AnalogInputDeadband => "analog_input_dead_band"
        case GroupType.StaticUnsignedInteger => "unsigned_integer"
        case _ => throw new Exception("unhandled variation")
      }
    }

    def getExtractMatcher(v: Variation): Iterator[String] = {

      val isEvent = v.parent.groupType.isEvent;

      def extract(v: Variation, conversion: String): Iterator[String] = {
        bracket(s"RangedVariation::${v.name}(seq) =>") {
          parenSemi(s"handler.handle_${getMeasName(v)}") {
            s"HeaderInfo::new(self.variation(), qualifier, ${isEvent}, ${v.hasFlags}),".eol ++
            s"&mut seq.iter().map(|(v,i)| (${conversion}, i))".eol
          } ++ "true".eol
        }
      }

      def simpleExtract(v: Variation): Iterator[String] = extract(v, "v.into()")

      // a packed state carries no flags or time, which the measurement's constructor fills in
      def packedExtract(v: Variation, measurement: String): Iterator[String] =
        extract(v, s"crate::app::measurement::${measurement}::packed(v)")

      v match {
        case SpecificAttribute => bracket(s"RangedVariation::${v.parent.name}(attr) =>") {
          "crate::master::handle_attributes(HeaderInfo::new(self.variation(), qualifier, false, false), attr, handler)".eol
        }
        case Group80Var1 => {
          bracket(s"RangedVariation::${v.name}(_) =>") {
            "false // internal indications".eol
          }
        }
        case Group1Var1 => packedExtract(v, "BinaryInput")
        case Group10Var1 => packedExtract(v, "BinaryOutputStatus")
        case _ : DoubleBitField => packedExtract(v, "DoubleBitBinaryInput")
        case _ : FixedSize => simpleExtract(v)
        case Group110AnyVar => {
          bracket(s"RangedVariation::${v.parent.name}VarX(_,seq) =>") {
            parenSemi("handler.handle_octet_string") {
              s"HeaderInfo::new(self.variation(), qualifier, ${isEvent}, ${v.hasFlags}),".eol ++
              "&mut seq.iter()".eol
            } ++ "true".eol
          }
        }
      }
    }
    
    bracket("impl<'a> RangedVariation<'a>") {
        oneArmPerVariation ++ bracket("pub(crate) fn extract_measurements_to<H: ReadHandler + ?Sized>(&self, qualifier: QualifierCode, handler: &mut H) -> bool") {
          bracket("match self") {
            withObjects.flatMap(getExtractMatcher).iterator
          }
        }
    }
  }

  // a range header of these names points or attributes, in a READ or any other function, and
  // carries no objects
  private def isObjectless(v: Variation): Boolean = v match {
    case _ : AnyVariation => true
    case AllAttributesRequest => true
    case _ => false
  }

  // the variations a range header can name: those that name points or attributes, and those whose
  // objects it carries outside a READ
  private lazy val (withoutObjects, withObjects) = variations.partition(isObjectless)

  // the variations a range header can name
  def variations : List[Variation] = {
    ObjectGroup.allVariations.flatMap { v =>
      v match {
        case _ : DoubleBitField => Some(v)
        case _ : SingleBitField => Some(v)
        case v : AnyVariation if v.parent.groupType.isStatic => Some(v)
        case v : AnyVariation if v.parent.groupType == GroupType.Command => Some(v)
        case v : FixedSize if v.parent.groupType.isStatic => Some(v)
        case v : SizedByVariation if v.parent.groupType.isStatic => Some(v)
        case v : AnyVariation if v.parent.groupType == GroupType.AnalogInputDeadband => Some(v)
        case v : FixedSize if v.parent.groupType == GroupType.AnalogInputDeadband => Some(v)
        case AllAttributesRequest => Some(v)
        case SpecificAttribute => Some(v)
        case _ => None
      }
    }
  }

}
