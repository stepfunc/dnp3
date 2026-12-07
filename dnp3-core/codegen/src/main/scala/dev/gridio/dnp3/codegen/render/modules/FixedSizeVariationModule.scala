// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

// The control variations are public and live in the control module (app/control/variations.rs);
// the others are crate-private and stay in app/variations.rs
object FixedSizeVariationModule {
  def nonControl : Module = new FixedSizeVariationModule(all.filterNot(isControl), "(crate)")
  def control : Module = new FixedSizeVariationModule(controlVariations, "")

  def controlVariations : List[FixedSize] = all.filter(isControl)

  private def isControl(gv : FixedSize) : Boolean = gv.parent.groupType == GroupType.Command

  private def all : List[FixedSize] = ObjectGroup.all.flatMap {
    g => g.variations.collect {
      case x : FixedSize => x
    }
  }
}

class FixedSizeVariationModule(variations : List[FixedSize], visibility : String) extends Module {

  def lines(implicit indent : Indentation) : Iterator[String] = {
    spaced(variations.map(v => structDefinition(v)).iterator) ++
    space ++
    spaced(variations.map(v => implFixedSizedVariation(v)).iterator) ++
    space ++
    spaced(variations.map(v => implDisplay(v)).iterator) ++
    space ++
    spaced(variations.map(v => implHasVariation(v)).iterator)

  }

  private def getFieldType(f: FixedSizeFieldType) : String = {
    f match {
      case UInt8Field => "u8"
      case UInt16Field => "u16"
      case UInt32Field => "u32"
      case S16Field => "i16"
      case S32Field => "i32"
      case Float32Field => "f32"
      case Float64Field => "f64"
      case x : EnumFieldType => x.model.name
      case x : CustomFieldTypeU8 => x.structName
      case TimestampField => "Timestamp"
    }
  }

  private def getCursorSuffix(f: FixedSizeFieldType) : String = {
    f match {
      case UInt8Field => "u8"
      case UInt16Field => "u16_le"
      case UInt32Field => "u32_le"
      case S16Field => "i16_le"
      case S32Field => "i32_le"
      case Float32Field => "f32_le"
      case Float64Field => "f64_le"
      case EnumFieldType(_) => "u8"
      case CustomFieldTypeU8(_) => "u8"
      case TimestampField => "u48_le"
    }
  }

  private def structDefinition(gv : FixedSize)(implicit indent: Indentation): Iterator[String] = {
    def field(f: FixedSizeField) : Iterator[String] = {
      Iterator(s"/// ${f.name} field of the variation") ++
      Iterator(s"pub${visibility} ${f.name}: ${getFieldType(f.typ)},")
    }

    val derives = if(gv.hasFloatingPoint) {
      "#[derive(Copy, Clone, Debug, PartialEq)]"
    } else {
      "#[derive(Copy, Clone, Debug, PartialEq, Eq)]"
    }

    commented(gv.fullDesc).eol ++ derives.eol ++
    bracket(s"pub${visibility} struct ${gv.name}") {
      gv.fields.flatMap(f => field(f)).iterator
    }
  }

  private def implDisplay(gv : FixedSize)(implicit indent: Indentation): Iterator[String] = {
    def fieldDisplayType(typ: FixedSizeFieldType): String = {
      typ match {
        case _ : EnumFieldType => "{:?}"
        case _ : CustomFieldTypeU8 => "{}"
        case _ => "{}"
      }
    }

    def fieldNames : String = {
      quoted(gv.fields.map( f=> s"${f.name}: ${fieldDisplayType(f.typ)}").mkString(" "))
    }

    def fieldArgExpression(f: FixedSizeField) : String = {

      def getFlagsFormatter : String = {
        def binary = "FlagFormatter::binary"
        def analog = "FlagFormatter::analog"
        def counter = "FlagFormatter::counter"
        def binaryOutputStatus = "FlagFormatter::binary_output_status"
        def doubleBitBinary = "FlagFormatter::double_bit_binary"

        gv.parent.groupType match {
          case GroupType.StaticBinary => binary
          case GroupType.BinaryEvent => binary
          case GroupType.AnalogOutputEvent => analog
          case GroupType.StaticAnalogOutputStatus => analog
          case GroupType.AnalogEvent => analog
          case GroupType.StaticAnalog => analog
          case GroupType.FrozenAnalogEvent => analog
          case GroupType.StaticFrozenAnalog => analog
          case GroupType.StaticCounter => counter
          case GroupType.CounterEvent => counter
          case GroupType.StaticFrozenCounter => counter
          case GroupType.FrozenCounterEvent => counter
          case GroupType.BinaryOutputEvent => binaryOutputStatus
          case GroupType.StaticBinaryOutputStatus => binaryOutputStatus
          case GroupType.StaticDoubleBinary => doubleBitBinary
          case GroupType.DoubleBinaryEvent => doubleBitBinary
          case GroupType.AnalogOutputCommandEvent => analog
          case GroupType.BinaryOutputCommandEvent => binary
          case _ => throw new Exception("unhandled group type")
        }
      }


      if(f.isFlags) {
        s"${getFlagsFormatter}(self.flags)"
      } else {
        s"self.${f.name}"
      }
    }

    def fieldArgs : String = {
      gv.fields.map(fieldArgExpression).mkString(", ")
    }

    bracket(s"impl core::fmt::Display for ${gv.name}") {
      bracket("fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result") {
        s"write!(f, ${fieldNames}, ${fieldArgs})".eol
      }
    }
  }

  private def implHasVariation(gv : FixedSize)(implicit indent: Indentation): Iterator[String] = {
    bracket(s"impl FixedSizeVariation for ${gv.name}") {
      s"const VARIATION : Variation = Variation::${gv.name};".eol
    }
  }

  private def implFixedSizedVariation(gv : FixedSize)(implicit indent: Indentation): Iterator[String] = {
    def readField(f : FixedSizeField) : String = {
      val inner = s"cursor.read_${getCursorSuffix(f.typ)}()?"
      f.typ match {
        case x : EnumFieldType => s"${x.model.name}::from(${inner})"
        case CustomFieldTypeU8(name) => s"${name}::from(${inner})"
        case TimestampField => s"Timestamp::new(${inner})"
        case _ => inner
      }
    }

    def writeField(f : FixedSizeField) : String = {
      def write(suffix: String) = s"cursor.write_${getCursorSuffix(f.typ)}(self.${f.name}${suffix})?;"
      f.typ match {
        case _ : EnumFieldType => s"self.${f.name}.write(cursor)?;"
        case CustomFieldTypeU8(name) => write(".as_u8()")
        case TimestampField => s"self.${f.name}.write(cursor)?;"
        case _ => write("")
      }
    }

    def implRead : Iterator[String] = {
        bracket(s"fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError>") {
          paren("Ok") {
            bracket(s"${gv.name}") {
              gv.fields.iterator.flatMap { f =>
                s"${f.name}: ${readField(f)},".eol
              }
            }
          }
        }
    }

    def implWrite : Iterator[String] = {
        bracket(s"fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError>") {
            gv.fields.iterator.flatMap { f =>
              writeField(f).eol
            } ++ "Ok(())".eol
        }
    }

    bracket(s"impl FixedSize for ${gv.name}") {
      s"const SIZE: u8 = ${gv.size};".eol ++
      implRead ++
      implWrite
    }
  }

}
