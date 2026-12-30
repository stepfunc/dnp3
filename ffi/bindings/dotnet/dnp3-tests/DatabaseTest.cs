// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using Microsoft.VisualStudio.TestTools.UnitTesting;
using dnp3;

namespace dnp3_tests
{
    // Database behavior that the bindings implement themselves rather than pass through.
    [TestClass]
    public class DatabaseTest
    {
        // never started: the test only uses the outstation's database, which works before its
        // channel starts
        static Outstation CreateOutstation(EventBufferConfig events) =>
            new OutstationChannelBuilder().AddOutstation(
                new OutstationConfig(1024, 1),
                new DatabaseConfig(events),
                new SmokeTest.OutstationApplication());

        // The bindings validate analog deadbands when converting the point config. A rejected add
        // must leave no point behind, so a valid add at the same index afterwards succeeds.
        [TestMethod]
        [Timeout(60000)]
        public void AnalogPointsWithInvalidDeadbandsAreNotAdded()
        {
            var outstation = CreateOutstation(EventBufferConfig.NoEvents());

            bool[] added = null;
            outstation.Transaction(db =>
            {
                added = new[]
                {
                    db.AddAnalogInput(0, EventClass.None, new AnalogInputConfig().WithDeadband(double.NaN)),
                    db.AddAnalogInput(0, EventClass.None, new AnalogInputConfig().WithDeadband(-1.0)),
                    db.AddAnalogInput(0, EventClass.None, new AnalogInputConfig().WithDeadband(1.0)),
                    db.AddAnalogOutputStatus(0, EventClass.None, new AnalogOutputStatusConfig().WithDeadband(double.NaN)),
                    db.AddAnalogOutputStatus(0, EventClass.None, new AnalogOutputStatusConfig().WithDeadband(-1.0)),
                    db.AddAnalogOutputStatus(0, EventClass.None, new AnalogOutputStatusConfig().WithDeadband(1.0)),
                };
            });

            CollectionAssert.AreEqual(new[] { false, false, true, false, false, true }, added);
        }

        // The bindings convert the event buffer configuration field by field. With a different
        // maximum for each class, four events in each class leave each class its own maximum, so
        // a maximum that reached another class would show.
        [TestMethod]
        [Timeout(60000)]
        public void EachClassBuffersItsOwnMaximum()
        {
            var outstation = CreateOutstation(new EventBufferConfig(1, 2, 3));

            ClassCount buffered = null;
            outstation.Transaction(db =>
            {
                db.AddBinaryInput(1, EventClass.Class1, new BinaryInputConfig());
                db.AddBinaryInput(2, EventClass.Class2, new BinaryInputConfig());
                db.AddBinaryInput(3, EventClass.Class3, new BinaryInputConfig());
                for (ushort index = 1; index <= 3; index++)
                {
                    foreach (var value in new[] { true, false, true, false })
                    {
                        db.UpdateBinaryInput(new BinaryInput(index, value, new Flags(Flag.Online), Timestamp.InvalidTimestamp()), UpdateOptions.DetectEvent());
                    }
                }
                // discarding every event reports how many each class held
                buffered = db.DiscardUnselectedEvents(EventClasses.All());
            });

            Assert.AreEqual(1u, buffered.NumClass1);
            Assert.AreEqual(2u, buffered.NumClass2);
            Assert.AreEqual(3u, buffered.NumClass3);
        }

        // records each attribute a read returns as the type of its callback, and the callback's arguments
        class AttributeReader : IReadHandler
        {
            public readonly List<object> Received = new List<object>();

            public void HandleStringAttr(HeaderInfo info, StringAttr attr, byte set, byte variation, string value) => Received.Add(("string", attr, set, variation, value));
            public void HandleUintAttr(HeaderInfo info, UintAttr attr, byte set, byte variation, uint value) => Received.Add(("uint", attr, set, variation, value));
            public void HandleIntAttr(HeaderInfo info, IntAttr attr, byte set, byte variation, int value) => Received.Add(("int", attr, set, variation, value));
            public void HandleBoolAttr(HeaderInfo info, BoolAttr attr, byte set, byte variation, bool value) => Received.Add(("bool", attr, set, variation, value));
            public void HandleTimeAttr(HeaderInfo info, TimeAttr attr, byte set, byte variation, ulong value) => Received.Add(("time", attr, set, variation, value));
            public void HandleFloatAttr(HeaderInfo info, FloatAttr attr, byte set, byte variation, double value) => Received.Add(("float", attr, set, variation, value));
            public void HandleVariationListAttr(HeaderInfo info, VariationListAttr attr, byte set, byte variation, ICollection<AttrItem> value) =>
                Received.Add(("list", attr, set, variation, string.Join(" ", value.Select(item => $"{item.Variation}:{item.Properties.IsWritable}"))));
        }

        // accepts the writes of strings and unsigned integers, and records them the same way
        class AttributeWriter : IOutstationApplication
        {
            public readonly List<object> Received = new List<object>();

            public bool WriteStringAttr(byte set, byte variation, StringAttr attrType, string value)
            {
                Received.Add(("string", attrType, set, variation, value));
                return true;
            }

            public bool WriteUintAttr(byte set, byte variation, UintAttr attrType, uint value)
            {
                Received.Add(("uint", attrType, set, variation, value));
                return true;
            }
        }

        // The bindings convert an attribute by its type, both ways, and separately for one that the
        // default set (0) defines and one of a private set. Every set, variation and value here is
        // distinct: catches a set and a variation swapped, a value of one type sent to another's
        // callback, a float or double narrowed to the other, and a write that isn't the one asked for.
        // The bindings can't define an octet or bit string, or write a type other than these two.
        [TestMethod]
        [Timeout(60000)]
        public async Task DeviceAttributesAreReadAndWritten()
        {
            var runtime = LifecycleTest.CreateRuntime();
            try
            {
                var application = new AttributeWriter();
                var serverBuilder = LifecycleTest.ServerBuilder();
                var station = LifecycleTest.AddChannel(serverBuilder, LifecycleTest.OutstationAddress, application);
                var defined = new List<AttrDefError>();
                station.Outstation.Transaction(db =>
                {
                    defined.Add(db.DefineTimeAttr(0, false, 198, 1_700_000_000_123));
                    defined.Add(db.DefineFloatAttr(0, false, 203, 0.1f));
                    defined.Add(db.DefineDoubleAttr(0, false, 204, 0.2));
                    defined.Add(db.DefineBoolAttr(0, false, 237, true));
                    defined.Add(db.DefineUintAttr(0, false, 240, 2048));
                    defined.Add(db.DefineStringAttr(0, true, 245, "here"));
                    defined.Add(db.DefineStringAttr(7, false, 11, "private"));
                    defined.Add(db.DefineUintAttr(7, true, 12, 4_000_000_000));
                    defined.Add(db.DefineIntAttr(7, false, 13, -70_000));
                    defined.Add(db.DefineTimeAttr(7, false, 14, 1_600_000_000_456));
                    defined.Add(db.DefineDoubleAttr(7, false, 15, -0.3));
                });
                CollectionAssert.AreEqual(Enumerable.Repeat(AttrDefError.Ok, 11).ToList(), defined);
                var server = OutstationServer.StartTcp(runtime, serverBuilder);

                var connected = new LifecycleTest.Connected();
                var channel = LifecycleTest.CreateChannel(runtime, server.GetLocalPort(), connected);
                var association = LifecycleTest.AddAssociation(channel, LifecycleTest.OutstationAddress, new SmokeTest.ReadHandler());
                channel.Enable();
                connected.Wait();

                async Task<List<object>> Read(params (byte Variation, byte Set)[] attributes)
                {
                    var request = new ReadRequest();
                    foreach (var (variation, set) in attributes) request.AddDeviceAttribute(variation, set);
                    var reader = new AttributeReader();
                    await channel.ReadWithHandler(association, request, reader).WaitAsync(LifecycleTest.WaitTimeout);
                    return reader.Received;
                }

                // 254 asks for every attribute of a set, and 255 for the list of its variations
                CollectionAssert.AreEqual(
                    new List<object>
                    {
                        ("time", TimeAttr.ConfigBuildDate, (byte)0, (byte)198, 1_700_000_000_123ul),
                        ("float", FloatAttr.DeviceLocationAltitude, (byte)0, (byte)203, (double)0.1f),
                        ("float", FloatAttr.DeviceLocationLongitude, (byte)0, (byte)204, 0.2),
                        ("bool", BoolAttr.SupportsBinaryInputEvents, (byte)0, (byte)237, true),
                        ("uint", UintAttr.MaxTxFragmentSize, (byte)0, (byte)240, 2048u),
                        ("string", StringAttr.UserAssignedLocation, (byte)0, (byte)245, "here"),
                        ("string", StringAttr.Unknown, (byte)7, (byte)11, "private"),
                        ("uint", UintAttr.Unknown, (byte)7, (byte)12, 4_000_000_000u),
                        ("int", IntAttr.Unknown, (byte)7, (byte)13, -70_000),
                        ("time", TimeAttr.Unknown, (byte)7, (byte)14, 1_600_000_000_456ul),
                        ("float", FloatAttr.Unknown, (byte)7, (byte)15, -0.3),
                        ("list", VariationListAttr.Unknown, (byte)7, (byte)255, "11:False 12:True 13:False 14:False 15:False"),
                    },
                    await Read((254, 0), (254, 7), (255, 7)));

                var write = new Request();
                write.AddStringAttribute(245, 0, "there");
                write.AddUintAttribute(12, 7, 3_000_000_000);
                await channel.SendAndExpectEmptyResponse(association, FunctionCode.Write, write).WaitAsync(LifecycleTest.WaitTimeout);
                var written = new List<object>
                {
                    ("string", StringAttr.UserAssignedLocation, (byte)0, (byte)245, "there"),
                    ("uint", UintAttr.Unknown, (byte)7, (byte)12, 3_000_000_000u),
                };
                CollectionAssert.AreEqual(written, application.Received);
                CollectionAssert.AreEqual(written, await Read((245, 0), (12, 7)));

                channel.Shutdown();
                server.Shutdown();
            }
            finally
            {
                runtime.Shutdown();
            }
        }
    }
}
