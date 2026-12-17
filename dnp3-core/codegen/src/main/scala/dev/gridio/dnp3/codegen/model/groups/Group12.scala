// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package dev.gridio.dnp3.codegen.model.groups

import dev.gridio.dnp3.codegen.model._
import dev.gridio.dnp3.codegen.model.FixedSizeField._
import dev.gridio.dnp3.codegen.model.VariationNames._

object Group12 extends ObjectGroup {
  def variations: List[Variation] = List(Group12Var0, Group12Var1)

  def group: Byte = 12

  def desc: String = "Binary Output Command"

  override def groupType: GroupType = GroupType.Command
}

object Group12Var0 extends AssignClassOnlyVariation(Group12, 0)

object Group12Var1 extends FixedSize(Group12, 1, crob)(
  FixedSizeField("code", CustomFieldTypeU8("ControlCode")),
  FixedSizeField("count", UInt8Field),
  FixedSizeField("on_time", UInt32Field),
  FixedSizeField("off_time", UInt32Field),
  commandStatus
)
