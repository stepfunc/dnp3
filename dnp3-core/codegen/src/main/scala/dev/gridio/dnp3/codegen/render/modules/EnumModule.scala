// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.enums.protocol._
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

object EnumModule {
  def application : Module = {
    new EnumModule(List(QualifierCode, FunctionCode))
  }
  def control : Module = {
    new EnumModule(List(TripCloseCode, OpType, CommandStatus))
  }
}

class EnumModule(enums: List[EnumModel]) extends Module {

  private def excludeWriteImpl(model : EnumModel) : Boolean = {
    model match  {
      case FunctionCode => true
      case OpType => true
      case TripCloseCode => true
      case _ => false
    }
  }

  private def lines(model : EnumModel)(implicit indentation: Indentation) : Iterator[String] = {
    def values: Iterator[String] = {
      model.values.flatMap(v => s"///  ${v.comment} (value == ${model.render(v.value)})".eol ++ s"${v.name},".eol).iterator
    }

    def tryFromValue: Iterator[String] = {
      s"/// The ${model.name} whose underlying value is the byte, or the byte itself if it names none".eol ++
      bracket(s"impl TryFrom<u8> for ${model.name}") {
        "type Error = u8;".eol ++
          space ++
          bracket("fn try_from(x: u8) -> Result<Self, u8>") {
            bracket("match x") {
              model.values.iterator.map(v => s"${model.render(v.value)} => Ok(${model.name}::${v.name}),") ++ "_ => Err(x),".eol
            }
          }
      }
    }

    def fromValue: Iterator[String] = {
      "/// create the enum from the underlying value".eol ++
      bracket("pub fn from(x: u8) -> Self") {
        bracket("match x") {
          model.values.iterator.map(v => s"${model.render(v.value)} => ${model.name}::${v.name},") ++ s"_ => ${model.name}::Unknown(x),".eol
        }
      }
    }

    def asValue: Iterator[String] = {
      def last : Iterator[String] = {
        if(model.captureUnknownValues) {
          s"${model.name}::Unknown(x) => x,".eol
        } else {
          Iterator.empty
        }
      }

      "/// convert the enum to its underlying value".eol ++
      bracket("pub fn as_u8(self) -> u8") {
        bracket("match self") {
          model.values.iterator.map(v => s"${model.name}::${v.name} => ${model.render(v.value)},") ++ last
        }
      }
    }

    def enumDefinition : Iterator[String] = {

      def derives = "#[derive(Copy, Clone, Debug, PartialEq, Eq)]"

      model.comments.map(commented).iterator ++
        derives.eol ++
        bracket(s"pub enum ${model.name}") {
          if(model.captureUnknownValues) {
            values ++ Iterator(commented("captures any value not defined in the enumeration"), "Unknown(u8),")
          } else {
            values
          }
        }
    }

    def write : Iterator[String] = {
      if(excludeWriteImpl(model)) {
        Iterator.empty
      }
      else {
        space ++
          bracket("pub(crate) fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError>") {
            s"cursor.write_u8(self.as_u8())".eol
          }
      }
    }

    def enumImpl : Iterator[String] = {
      bracket(s"impl ${model.name}") {
        (if(model.captureUnknownValues) fromValue ++ space else Iterator.empty) ++
          asValue ++
          write
      }
    }

    def conversions : Iterator[String] = {
      if(model.captureUnknownValues) Iterator.empty else space ++ tryFromValue
    }

    enumDefinition ++ space ++ enumImpl ++ conversions
  }

  // rustfmt-clean: blank lines carry no indentation and no blank line follows the last enum
  override def lines(implicit indentation: Indentation): Iterator[String] = {
    val definitions = enums.iterator.zipWithIndex.flatMap { case (m, i) =>
      (if (i == 0) Iterator.empty else space) ++ lines(m)
    }
    ("use scursor::{WriteCursor, WriteError};".eol ++ space ++ definitions).map(l => if (l.isBlank) "" else l)
  }
}
