// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

using Microsoft.VisualStudio.TestTools.UnitTesting;
using dnp3;

namespace dnp3_tests
{
    // Database behavior that the bindings implement themselves rather than pass through.
    [TestClass]
    public class DatabaseTest
    {
        // never bound: the test only uses the outstation's database
        const string Endpoint = "127.0.0.1:20136";

        static Outstation StartOutstation(Runtime runtime, EventBufferConfig events)
        {
            var server = OutstationServer.Create(runtime, new TcpServer(Endpoint), LinkErrorMode.Close);
            return server.StartOutstation(
                new OutstationBuilder(new OutstationConfig(1024, 1), new DatabaseConfig(events)),
                AddressFilter.Any(),
                dnp3.functional.ConnectionStateListener.create(state => { }),
                new SmokeTest.OutstationApplication(),
                new SmokeTest.OutstationInformation(),
                new SmokeTest.ControlHandler());
        }

        // The bindings validate analog deadbands when converting the point config. A rejected add
        // must leave no point behind, so a valid add at the same index afterwards succeeds.
        [TestMethod]
        [Timeout(60000)]
        public void AnalogPointsWithInvalidDeadbandsAreNotAdded()
        {
            var runtime = new Runtime(new RuntimeConfig { NumCoreThreads = 1 });
            try
            {
                var outstation = StartOutstation(runtime, EventBufferConfig.NoEvents());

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
            finally
            {
                runtime.Shutdown();
            }
        }

        // The bindings convert the event buffer configuration field by field. With a different
        // maximum for each class, four events in each class leave each class its own maximum, so
        // a maximum that reached another class would show.
        [TestMethod]
        [Timeout(60000)]
        public void EachClassBuffersItsOwnMaximum()
        {
            var runtime = new Runtime(new RuntimeConfig { NumCoreThreads = 1 });
            try
            {
                var outstation = StartOutstation(runtime, new EventBufferConfig(1, 2, 3));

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
            finally
            {
                runtime.Shutdown();
            }
        }
    }
}
