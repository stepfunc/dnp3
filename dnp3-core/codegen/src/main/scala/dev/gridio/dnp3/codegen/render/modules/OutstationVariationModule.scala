// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model.{AnyVariation, FixedSize, NoTimeTargets, ObjectGroup, OutstationFamily, RustScope, SizedByVariation, Variation}
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

/**
 * One variation enum of an outstation family: its static or its event variations
 */
private case class OutstationEnum(family: OutstationFamily, name: String, variations: List[Variation], isEvent: Boolean) {

  def kind: String = if (isEvent) "event" else "static"

  def snakeName: String = OutstationEnum.snakeCase(name)

  def noTimeTargets(v: Variation): Option[NoTimeTargets] = if (isEvent) family.noTimeTargets(v) else None
}

private object OutstationEnum {

  def snakeCase(s: String): String = s.flatMap(c => if (c.isUpper) s"_${c.toLower}" else c.toString).stripPrefix("_")

  def of(family: OutstationFamily): List[OutstationEnum] = {
    OutstationEnum(family, family.staticEnumName, family.staticVariations, isEvent = false) ::
      family.eventGroup.toList.map(_ => OutstationEnum(family, family.eventEnumName, family.eventVariations, isEvent = true))
  }

  def all: List[OutstationEnum] = OutstationFamily.withEnums.flatMap(of)

  def ffi: List[OutstationEnum] = all.filter(_.family.ffi)
}

/**
 * The items in order, with a blank line between each
 */
private def separated(items: List[Iterator[String]]): Iterator[String] = {
  items.iterator.zipWithIndex.flatMap { case (item, i) => if (i == 0) item else space ++ item }
}

/**
 * The static and event variation enums of the outstation's point types
 */
object OutstationVariationModule extends Module {

  override def lines(implicit indent: Indentation): Iterator[String] = {
    separated(OutstationEnum.all.map(e => definition(e)))
  }

  private def noTimeNote(t: NoTimeTargets): List[String] = t.unsynchronized match {
    case None => List(s"Events recorded without time are reported as `${t.withoutTime.name}`")
    case Some(u) => List(
      s"Events recorded with unsynchronized time are reported as `${u.name}` after an",
      "unsynchronized common time of occurrence (g51v2), and events recorded without time as",
      s"`${t.withoutTime.name}`"
    )
  }

  private def definition(e: OutstationEnum)(implicit indent: Indentation): Iterator[String] = {
    val visibility = e.family.scope match {
      case RustScope.Public => "pub"
      case RustScope.Crate => "pub(crate)"
      case RustScope.UnitStructs => throw new Exception(s"${e.family.name} has no generated enums")
    }

    commented(s"Enum representing all possible `${e.family.name}` ${e.kind} variations").eol ++
    e.family.cfg.iterator ++
    "#[derive(Copy, Clone, Debug, PartialEq, Eq)]".eol ++
    bracket(s"$visibility enum ${e.name}") {
      e.variations.iterator.flatMap { v =>
        commented(v.fullDesc).eol ++
        e.noTimeTargets(v).iterator.flatMap(t => "///".eol ++ noTimeNote(t).iterator.map(commented)) ++
        s"${v.name},".eol
      }
    }
  }
}

/**
 * The lists that tests use as inputs: every variation of a configured outstation enum, and the
 * variations a READ of each family can name
 */
object OutstationVariationListModule extends Module {

  override def lines(implicit indent: Indentation): Iterator[String] = {
    "use crate::app::Variation;".eol ++
    space ++
    "use super::variations::*;".eol ++
    space ++
    separated(lists)
  }

  // the families whose configurations the tests pick variations for
  private def configured(e: OutstationEnum): Boolean = e.family.scope == RustScope.Public

  private def lists(implicit indent: Indentation): List[Iterator[String]] = {
    val all = OutstationEnum.all.filter(configured).map(e => allVariations(e))
    val reads = OutstationFamily.all.flatMap { f =>
      val name = OutstationEnum.snakeCase(f.name).toUpperCase
      readList(s"${name}_STATIC_READS", s"static ${f.words} points", f.staticGroup) ::
        f.eventGroup.toList.map(g => readList(s"${name}_EVENT_READS", s"${f.words} events", g))
    }
    all ++ reads
  }

  // an array at an indentation depth the way rustfmt lays it out: on one line if it is short
  // enough, otherwise one item per line
  private def array(depth: Int, prefix: String, items: List[String], suffix: String)(implicit indent: Indentation): Iterator[String] = {
    val line = s"[${items.mkString(", ")}]"
    if (line.length <= 60 && 4 * depth + s"$prefix$line$suffix".length <= 100) {
      s"$prefix$line$suffix".eol
    } else {
      s"$prefix[".eol ++ indent(items.iterator.map(i => s"$i,")) ++ s"]$suffix".eol
    }
  }

  private def allVariations(e: OutstationEnum)(implicit indent: Indentation): Iterator[String] = {
    bracket(s"impl ${e.name}") {
      commented("Every variation, in order").eol ++
      array(1, "pub(crate) const ALL: &[Self] = &", e.variations.map(v => s"Self::${v.name}"), ";")
    }
  }

  private def readList(name: String, words: String, g: ObjectGroup)(implicit indent: Indentation): Iterator[String] = {
    g.variations.headOption match {
      case Some(_: AnyVariation) | Some(_: SizedByVariation) =>
      case _ => throw new Exception(s"${g.name} does not start with its any-variation")
    }
    val variations = g.variations.map {
      case v: SizedByVariation => s"Variation::${g.name}(${v.variation})"
      case v => s"Variation::${v.name}"
    }
    commented(s"The variations a READ of the ${words} can name, variation 0 first").eol ++
    array(0, s"pub(crate) const $name: &[Variation] = &", variations, ";")
  }
}

/**
 * How the outstation writes the events of each family with event enums: the type each variation
 * is encoded as, and the variation an event is written in when one is selected for it
 */
object EventVariationModule extends Module {

  override def lines(implicit indent: Indentation): Iterator[String] = {
    "use crate::app::measurement::*;".eol ++
    "use crate::app::variations::*;".eol ++
    "use crate::outstation::database::variations::*;".eol ++
    space ++
    "use super::traits::{Encoder, EventVariation};".eol ++
    space ++
    separated(OutstationEnum.all.filter(_.isEvent).map(e => variation(e)))
  }.map(l => if (l.isBlank) "" else l)

  // a variation whose time is relative to a common time object
  private def isRelative(v: Variation): Boolean = v match {
    case fs: FixedSize => fs.hasRelativeTime
    case _ => false
  }

  private def encodeArm(v: Variation): String = {
    val method = if (isRelative(v)) "cto" else "fixed"
    s"Self::${v.name} => encoder.$method::<${v.name}>(),"
  }

  private def forEventArms(e: OutstationEnum, v: Variation): List[String] = {
    val own = s"Self::${v.name}"
    e.noTimeTargets(v) match {
      case None => List(s"($own, _) => self,")
      case Some(NoTimeTargets(withoutTime, None)) => List(
        s"($own, None) => Self::${withoutTime.name},",
        s"($own, Some(_)) => self,"
      )
      case Some(NoTimeTargets(withoutTime, Some(unsynchronized))) => List(
        s"($own, None) => Self::${withoutTime.name},",
        s"($own, Some(Time::Unsynchronized(_))) => Self::${unsynchronized.name},",
        s"($own, Some(Time::Synchronized(_))) => self,"
      )
    }
  }

  private def variation(e: OutstationEnum)(implicit indent: Indentation): Iterator[String] = {
    val point = e.family.name
    e.family.cfg.iterator ++ bracket(s"impl EventVariation<$point> for ${e.name}") {
      bracket(s"fn encode<E: Encoder<$point>>(self, encoder: E) -> E::Output") {
        bracket("match self") {
          e.variations.iterator.map(encodeArm)
        }
      } ++
      space ++
      bracket(s"fn for_event(self, event: &$point) -> Self") {
        bracket("match (self, event.time)") {
          e.variations.iterator.flatMap(v => forEventArms(e, v))
        }
      }
    }
  }
}

/**
 * Defines the FFI variation enums of the outstation's point types in the bindings schema
 */
object FfiOutstationVariationSchemaModule extends Module {

  override def lines(implicit indent: Indentation): Iterator[String] = {
    "use oo_bindgen::model::{BackTraced, EnumHandle, LibraryBuilder, doc};".eol ++
    space ++
    separated(OutstationFamily.withEnums.filter(_.ffi).map(f => defineFn(f))).map(l => if (l.isBlank) "" else l)
  }

  private def link(e: OutstationEnum, v: Variation): String = s"{enum:${e.snakeName}.${FfiVariation.schemaName(v)}}"

  private def noTimeNote(e: OutstationEnum, t: NoTimeTargets): String = t.unsynchronized match {
    case None => s"Events recorded without time are reported as ${link(e, t.withoutTime)}."
    case Some(u) =>
      s"Events recorded with unsynchronized time are reported as ${link(e, u)} after an unsynchronized common time of occurrence (g51v2), and events recorded without time as ${link(e, t.withoutTime)}."
  }

  private def push(e: OutstationEnum, v: Variation)(implicit indent: Indentation): Iterator[String] = {
    val name = quoted(FfiVariation.schemaName(v))
    val desc = quoted(v.fullDesc)
    e.noTimeTargets(v) match {
      case Some(t) =>
        ".push(".eol ++ indent {
          s"$name,".eol ++
          s"doc($desc)".eol ++
          indent {
            s".details(${quoted(noTimeNote(e, t))}),".eol
          }
        } ++ ")?".eol
      case None =>
        // the line length at which rustfmt breaks the call's arguments onto their own lines
        if (s"$name, $desc".length <= 60) {
          s".push($name, $desc)?".eol
        } else {
          ".push(".eol ++ indent {
            s"$name,".eol ++ s"$desc,".eol
          } ++ ")?".eol
        }
    }
  }

  private def defineEnum(e: OutstationEnum, binding: String)(implicit indent: Indentation): Iterator[String] = {
    s"let $binding = lib".eol ++ indent {
      s".define_enum(${quoted(e.snakeName)})?".eol ++
      e.variations.iterator.flatMap(v => push(e, v)) ++
      s".doc(${quoted(s"${e.kind.capitalize} ${e.family.words} variation")})?".eol ++
      ".build()?;".eol
    }
  }

  private def defineFn(family: OutstationFamily)(implicit indent: Indentation): Iterator[String] = {
    val enums = OutstationEnum.of(family)
    val bindings = enums.map(e => s"${e.kind}_variation")
    commented(s"Defines the ${enums.map(_.kind).mkString(" and ")} variation enums of the ${family.words} points").eol ++
    s"pub(crate) fn define_${OutstationEnum.snakeCase(family.name)}_variations(".eol ++
    indent {
      "lib: &mut LibraryBuilder,".eol
    } ++
    bracket(s") -> BackTraced<(${enums.map(_ => "EnumHandle").mkString(", ")})>") {
      enums.zip(bindings).iterator.flatMap { case (e, b) => defineEnum(e, b) ++ space } ++
      s"Ok((${bindings.mkString(", ")}))".eol
    }
  }
}

/**
 * Converts the FFI variation enums of the outstation's point types to the Rust ones
 */
object FfiOutstationVariationConversionModule extends Module {

  override def lines(implicit indent: Indentation): Iterator[String] = {
    "use dnp3::outstation::database::*;".eol ++
    space ++
    "use crate::ffi;".eol ++
    space ++
    separated(OutstationEnum.ffi.map(e => conversion(e)))
  }

  private def conversion(e: OutstationEnum)(implicit indent: Indentation): Iterator[String] = {
    bracket(s"impl From<ffi::${e.name}> for ${e.name}") {
      bracket(s"fn from(from: ffi::${e.name}) -> Self") {
        bracket("match from") {
          e.variations.iterator.flatMap(v => s"ffi::${e.name}::${v.name} => Self::${v.name},".eol)
        }
      }
    }
  }
}
