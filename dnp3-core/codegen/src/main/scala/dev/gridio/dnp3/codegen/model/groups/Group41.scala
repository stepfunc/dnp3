// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.model.groups

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.FixedSizeField._
import dev.gridio.dnp3.codegen.model.VariationNames._

object Group41 extends ObjectGroup {
  def variations: List[Variation] = List(Group41Var0, Group41Var1, Group41Var2, Group41Var3, Group41Var4)

  def group: Byte = 41

  def desc: String = "Analog Output"

  override def groupType: GroupType = GroupType.Command
}
object Group41Var0 extends AssignClassOnlyVariation(Group41, 0)

object Group41Var1 extends FixedSize(Group41, 1, bit32)(value32, commandStatus)

object Group41Var2 extends FixedSize(Group41, 2, bit16)(value16, commandStatus)

object Group41Var3 extends FixedSize(Group41, 3, singlePrecision)(float32, commandStatus)

object Group41Var4 extends FixedSize(Group41, 4, doublePrecision)(float64, commandStatus)