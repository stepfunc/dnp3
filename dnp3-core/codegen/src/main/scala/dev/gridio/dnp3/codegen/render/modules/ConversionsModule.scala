// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

/** The conversions between the fixed-size variations and the measurements, one direction per module */
sealed abstract class ConversionsModule extends Module {

  /** The items the module's file imports */
  protected def uses(implicit indentation: Indentation): Iterator[String]

  /** Whether this direction converts the variation */
  protected def converts(fs: FixedSize): Boolean

  /** The impl for one variation, given the body of each direction */
  protected def convert(measurement: String, fs: FixedSize)
                       (toMeasurement: => Iterator[String])
                       (toVariation: => Iterator[String])
                       (implicit indentation: Indentation): Iterator[String]

  private def fixedSize(select: FixedSize => Boolean) : List[FixedSize] = {
    ObjectGroup.allVariations.flatMap { v=>
      v match {
        case fs : FixedSize if select(fs) && converts(fs) => Some(fs)
        case _ => None
      }
    }
  }

  def timeConversion(fs: FixedSize) : String = {
    def hasTime48 : Boolean = {
      fs.fields.exists(f => f.attr.contains(FieldAttribute.Timestamp48))
    }
    if(hasTime48) {
      "Some(Time::Synchronized(v.time))"
    } else {
      "None"
    }
  }

  def flagsConversion(fs: FixedSize) : String = {
    def hasFlags : Boolean = {
      fs.fields.exists(f => f.attr.contains(FieldAttribute.Flags))
    }
    if(hasFlags) {
      "Flags::new(v.flags)"
    } else {
      "Flags::ONLINE"
    }
  }

  private def binaryConversions(implicit indentation: Indentation) : Iterator[String] = {

    def binaryVariations : List[FixedSize] = {
      def isNonCTO(fs: FixedSize) : Boolean = {
        val isType = fs.parent.groupType == GroupType.StaticBinary || fs.parent.groupType == GroupType.BinaryEvent
        isType && !fs.hasRelativeTime
      }
      fixedSize(isNonCTO)
    }

    def binaryOutputStatusVariations : List[FixedSize] = {
      def isNonCTO(fs: FixedSize) : Boolean = {
        val isType = fs.parent.groupType == GroupType.StaticBinaryOutputStatus || fs.parent.groupType == GroupType.BinaryOutputEvent
        isType && !fs.hasRelativeTime
      }
      fixedSize(isNonCTO)
    }

    def single(name: String)(fs: FixedSize) : Iterator[String] = {
      def variationToMeas : Iterator[String] = {
        "let flags = Flags::new(v.flags);".eol ++
          bracket(s"${name}") {
            "value : flags.state(),".eol ++
              "flags,".eol ++
              s"time : ${timeConversion(fs)},".eol
          }
      }

      def measToVariation : Iterator[String] = {
          def fieldGetter(field: FixedSizeField): String = {
            field.typ match {
              case TimestampField => "Time::or_epoch(self.time).timestamp()"
              case UInt8Field if field.isFlags => "self.get_wire_flags()"
              case _ => throw new Exception(s"Unhandled field type in binary conversion: ${field.typ}")
            }
          }

          bracket(s"${fs.name}") {
            fs.fields.map(f => s"${f.name}: ${fieldGetter(f)},").iterator
          }
      }

      convert(name, fs)(variationToMeas)(measToVariation)
    }

    spaced(binaryVariations.map(single("BinaryInput")).iterator) ++
    space ++
    spaced(binaryOutputStatusVariations.map(single("BinaryOutputStatus")).iterator)
  }

  private def doubleBitBinaryConversions(implicit indentation: Indentation) : Iterator[String] = {

    def variations : List[FixedSize] = {
      def isNonCTO(fs: FixedSize) : Boolean = {
        val isType = fs.parent.groupType == GroupType.StaticDoubleBinary || fs.parent.groupType == GroupType.DoubleBinaryEvent
        isType && !fs.hasRelativeTime
      }
      fixedSize(isNonCTO)
    }

    def single(fs: FixedSize) : Iterator[String] = {
      def variationToMeas : Iterator[String] = {
        "let flags = Flags::new(v.flags);".eol ++
          bracket("DoubleBitBinaryInput") {
            "value : flags.double_bit_state(),".eol ++
              "flags,".eol ++
              s"time : ${timeConversion(fs)},".eol
          }
      }

      def measToVariation : Iterator[String] = {
        def fieldGetter(field: FixedSizeField): String = {
          field.typ match {
            case TimestampField => "Time::or_epoch(self.time).timestamp()"
            case UInt8Field if field.isFlags => "self.get_wire_flags()"
            case _ => throw new Exception(s"Unhandled field type in double bit binary conversion: ${field.typ}")
          }
        }

        bracket(s"${fs.name}") {
          fs.fields.map(f => s"${f.name}: ${fieldGetter(f)},").iterator
        }
      }

      convert("DoubleBitBinaryInput", fs)(variationToMeas)(measToVariation)
    }

    spaced(variations.map(single).iterator)
  }

  private def counterConversions(implicit indentation: Indentation) : Iterator[String] = {

    def counterVariations : List[FixedSize] = {
      def isType(fs: FixedSize) : Boolean = {
        fs.parent.groupType == GroupType.StaticCounter || fs.parent.groupType == GroupType.CounterEvent
      }
      fixedSize(isType)
    }

    def frozenCounterVariations : List[FixedSize] = {
      def isType(fs: FixedSize) : Boolean = {
        fs.parent.groupType == GroupType.StaticFrozenCounter || fs.parent.groupType == GroupType.FrozenCounterEvent
      }
      fixedSize(isType)
    }

    def single(name: String)(fs: FixedSize) : Iterator[String] = {
      def variationToMeas : Iterator[String] = {
        def cast : String = {
          val field = fs.fields.find(f => f.attr.contains(FieldAttribute.Value)).get
          field.typ match {
            case UInt32Field => ""
            case _ => ".into()"
          }
        }
        bracket(name) {
          s"value : v.value${cast},".eol ++
            s"flags: ${flagsConversion(fs)},".eol ++
            s"time : ${timeConversion(fs)},".eol
        }
      }

      def measToVariation : Iterator[String] = {
        def fieldGetter(field: FixedSizeField): String = {
          field.typ match {
            case TimestampField => "Time::or_epoch(self.time).timestamp()"
            case UInt16Field if field.isValue => "low_16_bits(self.value)"
            case UInt32Field if field.isValue => "self.value"
            case UInt8Field if field.isFlags => "self.flags.value"
            case _ => throw new Exception(s"Unhandled field type in counter conversion: ${field.typ}")
          }
        }

        bracket(s"${fs.name}") {
          fs.fields.map(f => s"${f.name}: ${fieldGetter(f)},").iterator
        }
      }



      convert(name, fs)(variationToMeas)(measToVariation)
    }

    spaced(counterVariations.map(single("Counter")).iterator) ++
    space ++
    spaced(frozenCounterVariations.map(single("FrozenCounter")).iterator)
  }

  private def analogConversions(implicit indentation: Indentation) : Iterator[String] = {

    def analogVariations : List[FixedSize] = {
      def isType(fs: FixedSize) : Boolean = {
        fs.parent.groupType == GroupType.StaticAnalog || fs.parent.groupType == GroupType.AnalogEvent
      }
      fixedSize(isType)
    }

    def analogOutputStatusVariations : List[FixedSize] = {
      def isType(fs: FixedSize) : Boolean = {
        fs.parent.groupType == GroupType.StaticAnalogOutputStatus || fs.parent.groupType == GroupType.AnalogOutputEvent
      }
      fixedSize(isType)
    }

    def frozenAnalogVariations: List[FixedSize] = {
      def isType(fs: FixedSize): Boolean = {
        fs.parent.groupType == GroupType.StaticFrozenAnalog || fs.parent.groupType == GroupType.FrozenAnalogEvent
      }

      fixedSize(isType)
    }

    def single(name: String)(fs: FixedSize) : Iterator[String] = {
      def variationToMeas : Iterator[String] = {
        def cast : String = {
          val field = fs.fields.find(f => f.attr.contains(FieldAttribute.Value)).get
          field.typ match {
            case Float64Field => ""
            case _ => ".into()"
          }
        }
        bracket(name) {
          s"value : v.value${cast},".eol ++
          s"flags: ${flagsConversion(fs)},".eol ++
          s"time : ${timeConversion(fs)},".eol
        }
      }

      def hasDoubleValue: Boolean = {
        fs.fields.exists(f => {
          f.isValue && {
            f.typ match {
              case Float64Field => true
              case _ => false
            }
          }
        })
      }

      def measToVariation : Iterator[String] = {
        def fieldGetter(field: FixedSizeField): String = {
          field.typ match {
            case TimestampField => "Time::or_epoch(self.time).timestamp()"
            case UInt8Field if field.isFlags => "self.flags.value"
            case EnumFieldType(_) => s"self.${field.name}"
            case _ if field.isValue => "self.value"
            case _ => throw new Exception(s"Unhandled field type in analog conversion: ${field.typ}")
          }
        }

        bracket(s"${fs.name}") {
          fs.fields.map(f => s"${f.name}: ${fieldGetter(f)},").iterator
        }
      }

      def measToVariationWithCast : Iterator[String] = {
        def getFlagsAndValue: String = {
           fs.fields.find(_.isValue).get.typ match {
             case S16Field => "self.to_i16()"
             case S32Field => "self.to_i32()"
             case Float32Field => "self.to_f32()"
             case _ => throw new Exception(s"Unhandled value type in analog cast conversion")
           }
        }

        def fieldGetter(field: FixedSizeField): String = {
          field.typ match {
            case TimestampField => "Time::or_epoch(self.time).timestamp()"
            case UInt8Field if field.isFlags => "_wire_flags.value"
            case EnumFieldType(_) => s"self.${field.name}"
            case _ if field.isValue => "_wire_value"
            case _ => throw new Exception(s"Unhandled field type in analog cast conversion: ${field.typ}")
          }
        }

        s"let (_wire_flags, _wire_value) = ${getFlagsAndValue};".eol ++
        bracket(s"${fs.name}") {
          fs.fields.map(f => s"${f.name}: ${fieldGetter(f)},").iterator
        }
      }

      convert(name, fs)(variationToMeas)(if(hasDoubleValue) measToVariation else measToVariationWithCast)
    }

    spaced(analogVariations.map(single("AnalogInput")).iterator) ++
    space ++
    spaced(analogOutputStatusVariations.map(single("AnalogOutputStatus")).iterator) ++
    (if(frozenAnalogVariations.isEmpty) Iterator.empty else space) ++
    spaced(frozenAnalogVariations.map(single("FrozenAnalogInput")).iterator)
  }

  override def lines(implicit indentation: Indentation): Iterator[String] = {
    uses ++
    space ++
    binaryConversions ++
    space ++
    doubleBitBinaryConversions ++
    space ++
    counterConversions ++
    space ++
    analogConversions
  }
}

/** What a master receives: `From` each variation for its measurement */
object ToMeasurementModule extends ConversionsModule {
  override def lines(implicit indentation: Indentation): Iterator[String] =
    super.lines ++ space ++ relativeTime

  /** Which objects need a common time of occurrence to convert */
  private def relativeTime(implicit indentation: Indentation): Iterator[String] =
    bracket("impl<I: Index> PrefixedVariation<'_, I>") {
      "/// True if objects of this variation have a time relative to a common time of occurrence".eol ++
      bracket("pub(crate) fn has_relative_time(&self) -> bool") {
        s"matches!(self, ${PrefixedVariationModule.relativeTimeVariations.mkString(" | ")})".eol
      }
    }

  override protected def uses(implicit indentation: Indentation): Iterator[String] =
    "use crate::app::generated::prefixed::PrefixedVariation;".eol ++
    "use crate::app::measurement::*;".eol ++
    "use crate::app::parse::traits::Index;".eol ++
    "use crate::app::variations::*;".eol

  override protected def converts(fs: FixedSize): Boolean = true

  override protected def convert(measurement: String, fs: FixedSize)
                                (toMeasurement: => Iterator[String])
                                (toVariation: => Iterator[String])
                                (implicit indentation: Indentation): Iterator[String] =
    bracket(s"impl From<${fs.name}> for ${measurement}") {
      bracket(s"fn from(v: ${fs.name}) -> Self") {
        toMeasurement
      }
    }
}

/** What an outstation sends: `ToVariation` of each measurement */
object ToVariationModule extends ConversionsModule {
  override protected def uses(implicit indentation: Indentation): Iterator[String] =
    "use crate::app::measurement::*;".eol ++
    "use crate::app::response::convert::*;".eol ++
    "use crate::app::variations::*;".eol

  // the outstation sends no g43, g31 or g33 objects, so they convert only from the wire
  override protected def converts(fs: FixedSize): Boolean = fs.parent.groupType match {
    case GroupType.AnalogOutputCommandEvent | GroupType.StaticFrozenAnalog | GroupType.FrozenAnalogEvent => false
    case _ => true
  }

  override protected def convert(measurement: String, fs: FixedSize)
                                (toMeasurement: => Iterator[String])
                                (toVariation: => Iterator[String])
                                (implicit indentation: Indentation): Iterator[String] =
    bracket(s"impl ToVariation<${fs.name}> for ${measurement}") {
      bracket(s"fn to_variation(&self) -> ${fs.name}") {
        toVariation
      }
    }
}
