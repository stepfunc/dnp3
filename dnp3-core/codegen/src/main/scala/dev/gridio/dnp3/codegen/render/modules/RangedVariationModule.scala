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
      def nameOnly = s"${v.name},".eol

      v match {
        case _ : SingleBitField => s"${v.name}(BitSequence<'a>),".eol
        case _ : DoubleBitField => s"${v.name}(DoubleBitSequence<'a>),".eol
        case _ : AnyVariation => nameOnly
        case _ : FixedSize => s"${v.name}(RangedSequence<'a, ${v.name}>),".eol
        case _ : SizedByVariation if v.parent.groupType.isStatic =>  {
          s"${v.parent.name}VarX(u8, RangedBytesSequence<'a>),".eol
        }
        case SpecificAttribute => s"${v.parent.name}(crate::app::attr::AttrSequence<'a>),".eol
        case AllAttributesRequest => nameOnly
      }
    }

    "#[derive(Debug, PartialEq)]".eol ++
      bracket("pub(crate) enum RangedVariation<'a>") {
        variations.iterator.flatMap(v =>  commented(v.fullDesc).eol ++ getVarDefinition(v))
      }

  }

  private def rangedVariationEnumImpl(implicit indent: Indentation) : Iterator[String] = {

    def getNonReadVarDefinition(v: Variation) : String = v match {
      case AllAttributesRequest => ""
      case SpecificAttribute => "(crate::app::attr::AttrSequence::parse_from_range(var, range, cursor)?)"
      case _ : AnyVariation => ""
      case _ : FixedSize => "(RangedSequence::parse(range, cursor)?)"
    }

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
        s"Variation::${v.parent.name}(var) => Ok(RangedVariation::${v.parent.name}${getNonReadVarDefinition(v)}),".eol
      }
      case _ => s"Variation::${v.name} => Ok(RangedVariation::${v.name}${getNonReadVarDefinition(v)}),".eol
    }

    def getVariationMatcher(v: Variation): Iterator[String] = v match {
      case AllAttributesRequest => s"RangedVariation::${v.name} => Variation::${v.name},".eol
      case SpecificAttribute => s"RangedVariation::${v.parent.name}(attr) => Variation::${v.parent.name}(attr.variation),".eol
      case _ : AnyVariation => s"RangedVariation::${v.name} => Variation::${v.name},".eol
      case _ : SizedByVariation => s"RangedVariation::${v.parent.name}VarX(x, _) => Variation::${v.parent.name}(*x),".eol
      case _ => s"RangedVariation::${v.name}(_) => Variation::${v.name},".eol
    }

    def getFmtMatcher(v: Variation): Iterator[String] = {
      def nothing = s"RangedVariation::${v.name} => Ok(()),".eol

      v match {
        case AllAttributesRequest => nothing
        case SpecificAttribute => s"RangedVariation::${v.parent.name}(x) => x.format(f),".eol
        case _ : AnyVariation => nothing
        case _ : SizedByVariation => {
          s"RangedVariation::${v.parent.name}VarX(_, seq) => format_indexed_items(f, seq.iter().map(|(x, i)| (Bytes::new(x), i))),".eol
        }

        case _ => s"RangedVariation::${v.name}(seq) => format_indexed_items(f, seq.iter()),".eol
      }
    }

    bracket("impl<'a> RangedVariation<'a>") {
      oneArmPerVariation ++ bracket("pub(crate) fn parse_non_read(v: Variation, qualifier: QualifierCode, range: Range, options: ParseOptions, cursor: &mut ReadCursor<'a>) -> Result<RangedVariation<'a>, ObjectParseError>") {
        bracket("match v") {
          variations.flatMap(getNonReadMatcher).iterator ++ "_ => Err(ObjectParseError::InvalidQualifierForVariation(v, qualifier)),".eol
        }
      } ++ space ++
        oneArmPerVariation ++ bracket("pub(crate) fn variation(&self) -> Variation") {
          bracket("match self") {
            variations.flatMap(getVariationMatcher).iterator
          }
        } ++ space ++
        oneArmPerVariation ++ bracket("pub(crate) fn format_objects(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result") {
          bracket("match self") {
            variations.flatMap(getFmtMatcher).iterator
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

      def notSupported = bracket(s"RangedVariation::${v.name} =>") {
        "false // extraction not supported".eol
      }

      v match {
        case AllAttributesRequest => notSupported
        case SpecificAttribute => bracket(s"RangedVariation::${v.parent.name}(attr) =>") {
          "crate::master::handle_attributes(HeaderInfo::new(self.variation(), qualifier, false, false), attr, handler)".eol
        }
        case _ : AnyVariation => notSupported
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
            variations.flatMap(getExtractMatcher).iterator
          }
        }
    }
  }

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
