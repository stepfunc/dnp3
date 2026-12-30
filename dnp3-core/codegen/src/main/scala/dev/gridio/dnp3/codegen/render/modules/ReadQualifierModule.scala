// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.render.modules

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.groups.{AllAttributesRequest, Group110, Group111, SpecificAttribute}
import dev.gridio.dnp3.codegen.render.*
import dev.gridio.dnp3.codegen.render.given_Conversion_String_RenderString

// a header that carries no objects is a variation and a qualifier (every header of a READ request,
// and all-objects headers of any function): this module renders which variations each qualifier
// can name
object ReadQualifierModule extends Module {

  override def lines(implicit indent: Indentation) : Iterator[String] = {
      "use crate::app::parse::parser::HeaderOnlyQualifier;".eol ++
      "use crate::app::variations::Variation;".eol ++
      space ++
      readQualifierImpl
  }

  private def readQualifierImpl(implicit indent: Indentation) : Iterator[String] = {

    def pattern(v: Variation, sizedByVariation: String) : String = v match {
      case _ : SizedByVariation => s"Variation::${v.parent.name}(${sizedByVariation})"
      case SpecificAttribute => s"Variation::${v.parent.name}(_)"
      case _ => s"Variation::${v.name}"
    }

    // a sized-by-variation group can be read by range only in variation 0, and by count in any
    // variation
    def accepts(qualifier: String, variations: Iterator[Variation], sizedByVariation: String) : Iterator[String] = {
      val patterns = variations.map(v => pattern(v, sizedByVariation)).toList
      s"${qualifier} => matches!(".eol ++ indent {
        "v,".eol ++
        patterns.iterator.zipWithIndex.map { case (p, i) => if (i == 0) p else s"| ${p}" }
      } ++ "),".eol
    }

    bracket("impl HeaderOnlyQualifier") {
      "/// true if a header with this qualifier and no objects can name the variation".eol ++
      oneArmPerVariation ++ bracket("pub(crate) fn accepts(self, v: Variation) -> bool") {
        bracket("match self") {
          accepts("HeaderOnlyQualifier::AllObjects", allObjectsVariations, "0") ++
          accepts("HeaderOnlyQualifier::Range(_, _)", RangedVariationModule.variations.iterator, "0") ++
          accepts("HeaderOnlyQualifier::Count(_, _)", CountVariationModule.variations, "_")
        }
      }
    }

  }

  // the variations an all-objects header can name, in a READ or any other function
  private def allObjectsVariations : Iterator[Variation] = {
    ObjectGroup.allVariations.iterator.collect {
      case v : SingleBitField => v
      case v : DoubleBitField => v
      case v : ClassData => v
      case v : AnyVariation => v
      case v : FixedSize if v.parent.groupType.isStatic || v.parent.groupType.isEvent => v
      case v : FixedSize if v.parent.groupType == GroupType.AnalogInputDeadband => v
      case v if v.parent == Group110 || v.parent == Group111 => v
      case AllAttributesRequest => AllAttributesRequest
      case SpecificAttribute => SpecificAttribute
    }
  }

}
