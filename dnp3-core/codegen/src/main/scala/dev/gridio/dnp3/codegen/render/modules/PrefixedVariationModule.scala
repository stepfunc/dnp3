// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.groups._
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

object PrefixedVariationModule extends Module {

  override def lines(implicit indent: Indentation) : Iterator[String] = {
      "use crate::app::variations::*;".eol ++
      s"use crate::app::control::{${FixedSizeVariationModule.controlVariations.map(_.name).mkString(", ")}};".eol ++
      "use crate::app::parse::count::CountSequence;".eol ++
      "use crate::app::parse::parser::*;".eol ++
      "use crate::app::parse::traits::Index;".eol ++
      "use crate::app::parse::prefix::Prefix;".eol ++
      "use crate::app::parse::bytes::*;".eol ++
      "use crate::app::parse::options::ParseOptions;".eol ++
      "use crate::app::ObjectParseError;".eol ++
      space ++
      "use scursor::ReadCursor;".eol ++
      space ++
      enumDefinition ++
      space ++
      enumImpl
  }

  private def enumDefinition(implicit indent: Indentation) : Iterator[String] = {

    def definition(v : Variation) : Iterator[String] = {
      v match {
        case SpecificAttribute => {
          "Group0(crate::app::attr::AttrSequence<'a>),".eol
        }
        case _ : SizedByVariation =>{
          "Group111VarX(u8, PrefixedBytesSequence<'a, I>),".eol
        }
        case _ => s"${v.name}(CountSequence<'a, Prefix<I, ${v.name}>>),".eol
      }
    }

    "#[derive(Debug)]".eol ++
      bracket("pub(crate) enum PrefixedVariation<'a, I> where I : Index") {
        variations.iterator.flatMap(v =>  commented(v.fullDesc).eol ++ definition(v))
      }

  }

  private def enumImpl(implicit indent: Indentation) : Iterator[String] = {

    def parseMatcher(v: Variation) : Iterator[String] = v match {
      case SpecificAttribute => {
        s"Variation::Group0(var) => Ok(PrefixedVariation::Group0(crate::app::attr::AttrSequence::parse_prefixed::<I>(var, count, cursor)?)),".eol
      }
      case Group111AnyVar => {
          "Variation::Group111(x) => Ok(PrefixedVariation::Group111VarX(x, PrefixedBytesSequence::parse(options, x, count, cursor)?)),".eol
      }
      case _ => {
        s"Variation::${v.name} => Ok(PrefixedVariation::${v.name}(CountSequence::parse(count, cursor)?)),".eol
      }
    }
    def fmtMatcher(v: Variation): Iterator[String] = v match {
      case SpecificAttribute => {
        s"PrefixedVariation::${v.parent.name}(attr) => attr.format(f),".eol
      }
      case _ : SizedByVariation => {
        s"PrefixedVariation::${v.parent.name}VarX(_, seq) => format_indexed_items(f, seq.iter().map(|(x, i)| (Bytes::new(x), i))),".eol
      }
      case _ : FixedSize => {
        s"PrefixedVariation::${v.name}(seq) => format_prefixed_items(f, seq.iter()),".eol
      }
    }

    def variationMatcher(v: Variation): Iterator[String] = v match {
      case SpecificAttribute =>
        "PrefixedVariation::Group0(attr) => Variation::Group0(attr.variation),".eol
      case _ : SizedByVariation =>
        s"PrefixedVariation::${v.parent.name}VarX(x, _) => Variation::${v.parent.name}(*x),".eol
      case _ =>
        s"PrefixedVariation::${v.name}(_) => Variation::${v.name},".eol
    }

    bracket("impl<'a, I> PrefixedVariation<'a, I> where I : Index") {
      oneArmPerVariation ++ bracket("pub(crate) fn parse(v: Variation, count: u16, options: ParseOptions, cursor: &mut ReadCursor<'a>) -> Result<PrefixedVariation<'a, I>, ObjectParseError>") {
        bracket("match v") {
          variations.flatMap(parseMatcher) ++ "_ => Err(ObjectParseError::InvalidQualifierForVariation(v, I::COUNT_AND_PREFIX_QUALIFIER)),".eol
        }
      } ++ space ++
        oneArmPerVariation ++ bracket("pub(crate) fn variation(&self) -> Variation") {
          bracket("match self") {
            variations.flatMap(variationMatcher)
          }
        } ++ space ++
        "/// True if objects of this variation have a time relative to a common time of occurrence".eol ++
        bracket("pub(crate) fn has_relative_time(&self) -> bool") {
          s"matches!(self, ${relativeTimeVariations.mkString(" | ")})".eol
        } ++ space ++
        oneArmPerVariation ++ bracket("pub(crate) fn format_objects(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result") {
          bracket("match self") {
            variations.flatMap(fmtMatcher).iterator
          }
        }

    }
  }

  def extractionImpl(implicit indent: Indentation): Iterator[String] = {
    def infoMatcher(v: Variation) : Iterator[String] = {
      val isEvent = v.parent.groupType.isEvent;
      v match {
        case SpecificAttribute => {
          s"PrefixedVariation::Group0(attr) => HeaderInfo::new(Variation::Group0(attr.variation), I::COUNT_AND_PREFIX_QUALIFIER, false, false),".eol
        }
        case _ : SizedByVariation =>  {
          s"PrefixedVariation::${v.parent.name}VarX(x, _) =>  HeaderInfo::new(Variation::${v.parent.name}(*x), I::COUNT_AND_PREFIX_QUALIFIER, ${isEvent}, ${v.hasFlags}),".eol
        }
        case _ =>  {
          s"PrefixedVariation::${v.name}(_) => HeaderInfo::new(Variation::${v.name}, I::COUNT_AND_PREFIX_QUALIFIER, ${isEvent}, ${v.hasFlags}),".eol
        }
      }
    }


    def extractMatcher(v: Variation) : Iterator[String] = {
      def getName : String = v.parent.groupType match {
        case GroupType.BinaryEvent => "binary_input"
        case GroupType.DoubleBinaryEvent => "double_bit_binary_input"
        case GroupType.BinaryOutputEvent => "binary_output_status"
        case GroupType.CounterEvent => "counter"
        case GroupType.FrozenCounterEvent => "frozen_counter"
        case GroupType.AnalogEvent => "analog_input"
        case GroupType.FrozenAnalogEvent => "frozen_analog_input"
        case GroupType.AnalogOutputEvent => "analog_output_status"
        case GroupType.AnalogOutputCommandEvent => "analog_output_command_event"
        case GroupType.BinaryOutputCommandEvent => "binary_output_command_event"
        case _ => throw new Exception("unhandled variation")
      }

      v match {
        case _ if v.parent.groupType == GroupType.Command => {
          bracket(s"PrefixedVariation::${v.name}(_) =>") {
            "false // command".eol
          }
        }
        case SpecificAttribute => {
          bracket(s"PrefixedVariation::${v.parent.name}(attr) =>") {
            "let info = self.get_header_info();".eol ++
            "crate::master::handle_attributes(info.variation, info.qualifier, attr, handler)".eol
          }
        }
        case _ if v.parent.groupType == GroupType.AnalogInputDeadband => {
          bracket(s"PrefixedVariation::${v.name}(_) =>") {
            "false // dead-band".eol
          }
        }
        case Group111AnyVar => {
          bracket(s"PrefixedVariation::Group111VarX(_, seq) =>") {
            parenSemi("handler.handle_octet_string") {
              "self.get_header_info(),".eol ++
              "&mut seq.iter().map(|x| (x.0, x.1.widen_to_u16()))".eol
            } ++ "true".eol
          }
        }
        case Group2Var3 => {
          bracket(s"PrefixedVariation::${v.name}(seq) =>") {
            parenSemi("handler.handle_binary_input") {
              "self.get_header_info(),".eol ++
              "&mut seq.iter().map( |x| (x.value.to_measurement(cto), x.index.widen_to_u16()))".eol
            } ++ "true".eol
          }
        }
        case Group4Var3 => {
          bracket(s"PrefixedVariation::${v.name}(seq) =>") {
            parenSemi("handler.handle_double_bit_binary_input") {
              "self.get_header_info(),".eol ++
              "&mut seq.iter().map( |x| (x.value.to_measurement(cto), x.index.widen_to_u16()))".eol
            } ++ "true".eol
          }
        }
        case _ => {
          bracket(s"PrefixedVariation::${v.name}(seq) =>") {
            parenSemi(s"handler.handle_${getName}") {
              "self.get_header_info(),".eol ++
              "&mut seq.iter().map(|x| (x.value.into(), x.index.widen_to_u16()))".eol
            } ++ "true".eol
          }
        }
      }
    }

    bracket("impl<'a, I> PrefixedVariation<'a, I> where I : Index") {
      oneArmPerVariation ++ bracket("pub(crate) fn extract_measurements_to<H: ReadHandler + ?Sized>(&self, cto: Option<Time>, handler: &mut H) -> bool") {
        bracket("match self") {
          variations.flatMap(extractMatcher).iterator
        }
      } ++ space ++
        oneArmPerVariation ++ bracket("pub(crate) fn get_header_info(&self) -> HeaderInfo") {
          bracket("match self") {
            variations.flatMap(infoMatcher).iterator
          }
        }
    }
  }

  private def relativeTimeVariations : Iterator[String] = {
    variations.collect {
      case fs : FixedSize if fs.hasRelativeTime => s"PrefixedVariation::${fs.name}(_)"
    }
  }

  def variations : Iterator[Variation] = {
    ObjectGroup.allVariations.iterator.collect {
      case v : SizedByVariation if v.parent == Group111 => v
      case v : FixedSize if v.parent.groupType == GroupType.AnalogInputDeadband => v
      case v : FixedSize if v.parent.groupType.isEvent || v.parent.groupType == GroupType.Command => v
      case SpecificAttribute => SpecificAttribute
    }
  }

}
