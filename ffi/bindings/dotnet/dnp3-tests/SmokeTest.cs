// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

using System;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.VisualStudio.TestTools.UnitTesting;
using dnp3;

namespace dnp3_tests
{
    // Smoke test of the .NET bindings: outstations and a master in one process, talking over TCP
    // loopback. It checks that the library loads and that calls, callbacks and async completions
    // cross the boundary: a class 0 read returns the outstation's values, to the association's
    // read handler or to a read's own, a read handler can abort its read, and a direct operate
    // reaches the outstation's application, on a channel of one outstation and of two.
    [TestClass]
    public class SmokeTest
    {
        const string Host = "127.0.0.1";
        const ushort Port = 20103;
        const ushort MultiDropPort = 20106;
        const ushort OutstationAddress = 1024;
        const ushort MasterAddress = 1;
        static readonly TimeSpan WaitTimeout = TimeSpan.FromSeconds(10);

        internal class Control
        {
            public ushort Index;
            public OpType OpType;
            public OperateType OperateType;
            public byte Count;
            public uint OnTime;
            public uint OffTime;
        }

        // keeps every default but the CROB operate, which it records
        internal class OutstationApplication : IOutstationApplication
        {
            readonly TaskCompletionSource<Control> received = new TaskCompletionSource<Control>(TaskCreationOptions.RunContinuationsAsynchronously);

            public Task<Control> Received => received.Task;

            public CommandStatus OperateG12v1(Group12Var1 value, ushort index, OperateType opType, DatabaseHandle databaseHandle)
            {
                received.TrySetResult(new Control { Index = index, OpType = value.Code.OpType, OperateType = opType, Count = value.Count, OnTime = value.OnTime, OffTime = value.OffTime });
                return CommandStatus.Success;
            }
        }

        // names the interface again, so that its select replaces the interface's default
        class ThrowingSelectApplication : OutstationApplication, IOutstationApplication
        {
            public CommandStatus SelectG12v1(Group12Var1 value, ushort index, DatabaseHandle databaseHandle) =>
                throw new InvalidOperationException("the select fails");
        }

        // records binary input 0 and analog input 0, and ends each fragment with EndAction; the read
        // completes after the handler runs
        internal class ReadHandler : IReadHandler
        {
            readonly object mutex = new object();
            public ReadAction EndAction = ReadAction.ContinueReading;
            bool? binaryValue;
            double? analogValue;

            public bool? BinaryValue { get { lock (mutex) { return binaryValue; } } }
            public double? AnalogValue { get { lock (mutex) { return analogValue; } } }

            // called on the master's task each time binary inputs are received
            public Action OnBinaryInput = () => { };

            public void HandleBinaryInput(HeaderInfo info, ICollection<BinaryInput> values)
            {
                OnBinaryInput();
                foreach (var value in values)
                {
                    if (value.Index == 0) { lock (mutex) { binaryValue = value.Value; } }
                }
            }

            public void HandleAnalogInput(HeaderInfo info, ICollection<AnalogInput> values)
            {
                foreach (var value in values)
                {
                    if (value.Index == 0) { lock (mutex) { analogValue = value.Value; } }
                }
            }

            public void BeginFragment(ReadType readType, ResponseHeader header) { }
            public ReadAction EndFragment(ReadType readType, ResponseHeader header) { return EndAction; }
            public void HandleDoubleBitBinaryInput(HeaderInfo info, ICollection<DoubleBitBinaryInput> values) { }
            public void HandleBinaryOutputStatus(HeaderInfo info, ICollection<BinaryOutputStatus> values) { }
            public void HandleCounter(HeaderInfo info, ICollection<Counter> values) { }
            public void HandleFrozenCounter(HeaderInfo info, ICollection<FrozenCounter> values) { }
            public void HandleFrozenAnalogInput(HeaderInfo info, ICollection<FrozenAnalogInput> values) { }
            public void HandleAnalogOutputStatus(HeaderInfo info, ICollection<AnalogOutputStatus> values) { }
            public void HandleBinaryOutputCommandEvent(HeaderInfo info, ICollection<BinaryOutputCommandEvent> values) { }
            public void HandleAnalogOutputCommandEvent(HeaderInfo info, ICollection<AnalogOutputCommandEvent> values) { }
            public void HandleUnsignedInteger(HeaderInfo info, ICollection<UnsignedInteger> values) { }
            public void HandleAnalogInputDeadBand(HeaderInfo info, ICollection<AnalogInputDeadBand> values) { }
            public void HandleOctetString(HeaderInfo info, ICollection<OctetString> values) { }
            public void HandleAbsTime(HeaderInfo info, Timestamp time) { }
            public void HandleStringAttr(HeaderInfo info, StringAttr attr, byte set, byte variation, string value) { }
            public void HandleVariationListAttr(HeaderInfo info, VariationListAttr attr, byte set, byte variation, ICollection<AttrItem> value) { }
            public void HandleUintAttr(HeaderInfo info, UintAttr attr, byte set, byte variation, uint value) { }
            public void HandleBoolAttr(HeaderInfo info, BoolAttr attr, byte set, byte variation, bool value) { }
            public void HandleIntAttr(HeaderInfo info, IntAttr attr, byte set, byte variation, int value) { }
            public void HandleTimeAttr(HeaderInfo info, TimeAttr attr, byte set, byte variation, ulong value) { }
            public void HandleFloatAttr(HeaderInfo info, FloatAttr attr, byte set, byte variation, double value) { }
            public void HandleOctetStringAttr(HeaderInfo info, OctetStringAttr attr, byte set, byte variation, ICollection<byte> value) { }
            public void HandleBitStringAttr(HeaderInfo info, BitStringAttr attr, byte set, byte variation, ICollection<byte> value) { }
        }

        // supplies no time, and records the reads the association's tasks report; the other
        // callbacks keep their default
        internal class MasterApplication : IMasterApplication
        {
            int readsStarted;
            readonly TaskCompletionSource<FunctionCode> readSucceeded = new TaskCompletionSource<FunctionCode>(TaskCreationOptions.RunContinuationsAsynchronously);
            readonly TaskCompletionSource<TaskError> readFailed = new TaskCompletionSource<TaskError>(TaskCreationOptions.RunContinuationsAsynchronously);

            public int ReadsStarted => Volatile.Read(ref readsStarted);
            // the function code of the first read that succeeded
            public Task<FunctionCode> ReadSucceeded => readSucceeded.Task;
            // the error of the first read that failed
            public Task<TaskError> ReadFailed => readFailed.Task;

            public UtcTimestamp GetCurrentTime() => UtcTimestamp.Invalid();

            public void TaskStart(TaskType taskType, FunctionCode functionCode, byte seq)
            {
                if (taskType == TaskType.UserRead) Interlocked.Increment(ref readsStarted);
            }

            public void TaskSuccess(TaskType taskType, FunctionCode functionCode, byte seq)
            {
                if (taskType == TaskType.UserRead) readSucceeded.TrySetResult(functionCode);
            }

            public void TaskFail(TaskType taskType, TaskError error)
            {
                if (taskType == TaskType.UserRead) readFailed.TrySetResult(error);
            }
        }

        // no startup integrity poll or unsolicited setup, so only the test's own requests are made
        internal static AssociationConfig QuietAssociation()
        {
            var config = new AssociationConfig();
            config.SetDisableUnsolClasses(EventClasses.None());
            config.SetEnableUnsolClasses(EventClasses.None());
            config.SetStartupIntegrityClasses(Classes.None());
            return config;
        }

        [TestMethod]
        [Timeout(60000)]
        public async Task MasterReadsAndOperatesOutstation()
        {
            var runtime = new Runtime(new RuntimeConfig { NumCoreThreads = 2 });
            try
            {
                var serverBuilder = new OutstationServerBuilder(new TcpServerConfig(Host, Port), LinkErrorMode.Close);
                var application = new ThrowingSelectApplication();
                var builder = new OutstationChannelBuilder();
                builder.SetWriteTimeout(TimeSpan.FromSeconds(10));
                AddOutstation(builder, OutstationAddress, application, true, 42.0);
                var outstationChannel = serverBuilder.AddChannel(
                    builder,
                    AddressFilter.Any(),
                    dnp3.functional.ConnectionStateListener.create(state => { })
                );
                // adding the channel took the builder: what's left only reports that it was consumed
                var consumed = Assert.ThrowsException<ParamException>(() => AddOutstation(builder, 1025, application, true, 42.0));
                Assert.AreEqual(ParamError.Consumed, consumed.error);
                var server = OutstationServer.StartTcp(runtime, serverBuilder);
                // a channel starts disabled
                outstationChannel.Enable();

                var connected = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                var channelConfig = new MasterChannelConfig(MasterAddress);
                channelConfig.SetWriteTimeout(TimeSpan.FromSeconds(10));
                var channel = MasterChannel.CreateTcpClient(
                    runtime,
                    new TcpClientConfig(new EndpointList(Host, Port)),
                    channelConfig,
                    dnp3.functional.ClientStateListener.create(state =>
                    {
                        if (state == ClientState.Connected) connected.TrySetResult(true);
                    }));
                // no startup integrity poll or unsolicited setup, so only the test's own requests are made
                var readHandler = new ReadHandler();
                var masterApplication = new MasterApplication();
                var association = channel.AddAssociation(
                    OutstationAddress,
                    QuietAssociation(),
                    readHandler,
                    masterApplication
                );
                channel.Enable();
                await connected.Task.WaitAsync(WaitTimeout);

                // a read with a handler of its own returns the values to that handler only: catches
                // values sent to the association's handler instead, or to both. Its task is still the
                // association's: catches task callbacks that don't reach the association's application
                var ownReads = new ReadHandler();
                await channel.ReadWithHandler(association, Class0(), ownReads).WaitAsync(WaitTimeout);
                Assert.AreEqual(true, ownReads.BinaryValue);
                Assert.AreEqual(42.0, ownReads.AnalogValue);
                Assert.IsNull(readHandler.BinaryValue);
                Assert.IsNull(readHandler.AnalogValue);
                Assert.AreEqual(FunctionCode.Read, await masterApplication.ReadSucceeded.WaitAsync(WaitTimeout));
                Assert.AreEqual(1, masterApplication.ReadsStarted);

                // a read whose handler aborts it fails with ReadAborted, and so does its task:
                // catches either error mapped to another value on its way across the boundary
                var aborting = new ReadHandler { EndAction = ReadAction.Abort };
                var aborted = await Assert.ThrowsExceptionAsync<ReadException>(
                    () => channel.ReadWithHandler(association, Class0(), aborting).WaitAsync(WaitTimeout)
                );
                Assert.AreEqual(ReadError.ReadAborted, aborted.error);
                Assert.AreEqual(TaskError.ReadAborted, await masterApplication.ReadFailed.WaitAsync(WaitTimeout));

                // a class 0 read returns the outstation's values to the association's handler: catches
                // a read's own handler that replaces the association's for later reads
                await channel.Read(association, Class0()).WaitAsync(WaitTimeout);
                Assert.AreEqual(true, readHandler.BinaryValue);
                Assert.AreEqual(42.0, readHandler.AnalogValue);

                // a select that throws answers a failure without IIN2.2 (HARDWARE_ERROR), and the operate
                // below shows that the session goes on: catches a throw that answers SUCCESS, or the
                // default of NOT_SUPPORTED, which the master reports as an IIN error
                var failed = await Assert.ThrowsExceptionAsync<CommandException>(
                    () => channel.Operate(association, CommandMode.SelectBeforeOperate, LatchOn()).WaitAsync(WaitTimeout)
                );
                Assert.AreEqual(CommandError.BadStatus, failed.error);

                // a direct operate reaches the outstation's application
                await channel.Operate(association, CommandMode.DirectOperate, LatchOn()).WaitAsync(WaitTimeout);
                var control = await application.Received.WaitAsync(WaitTimeout);
                Assert.AreEqual((ushort)0, control.Index);
                Assert.AreEqual(OpType.LatchOn, control.OpType);
                Assert.AreEqual(OperateType.DirectOperate, control.OperateType);
                Assert.AreEqual((byte)1, control.Count);
                Assert.AreEqual(1000u, control.OnTime);
                Assert.AreEqual(2000u, control.OffTime);

                channel.Shutdown();
                server.Shutdown();
            }
            finally
            {
                runtime.Shutdown();
            }
        }

        // catches a channel that serves only its first outstation, one that answers an outstation
        // from another's database, and one that calls the first outstation's callbacks for the second
        [TestMethod]
        [Timeout(60000)]
        public async Task MasterReachesEachOutstationOfAChannel()
        {
            var runtime = new Runtime(new RuntimeConfig { NumCoreThreads = 2 });
            try
            {
                const ushort secondAddress = 1025;
                var firstControls = new OutstationApplication();
                var secondControls = new OutstationApplication();
                var builder = new OutstationChannelBuilder();
                AddOutstation(builder, OutstationAddress, firstControls, true, 42.0);
                AddOutstation(builder, secondAddress, secondControls, false, 7.0);
                var serverBuilder = new OutstationServerBuilder(new TcpServerConfig(Host, MultiDropPort), LinkErrorMode.Close);
                var outstationChannel = serverBuilder.AddChannel(
                    builder,
                    AddressFilter.Any(),
                    dnp3.functional.ConnectionStateListener.create(state => { })
                );
                var server = OutstationServer.StartTcp(runtime, serverBuilder);
                outstationChannel.Enable();

                var connected = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                var channel = MasterChannel.CreateTcpClient(
                    runtime,
                    new TcpClientConfig(new EndpointList(Host, MultiDropPort)),
                    new MasterChannelConfig(MasterAddress),
                    dnp3.functional.ClientStateListener.create(state =>
                    {
                        if (state == ClientState.Connected) connected.TrySetResult(true);
                    }));
                var firstReads = new ReadHandler();
                var secondReads = new ReadHandler();
                var first = channel.AddAssociation(
                    OutstationAddress,
                    QuietAssociation(),
                    firstReads,
                    new MasterApplication()
                );
                var second = channel.AddAssociation(
                    secondAddress,
                    QuietAssociation(),
                    secondReads,
                    new MasterApplication()
                );
                channel.Enable();
                await connected.Task.WaitAsync(WaitTimeout);

                await channel.Read(first, Class0()).WaitAsync(WaitTimeout);
                await channel.Read(second, Class0()).WaitAsync(WaitTimeout);
                Assert.AreEqual(true, firstReads.BinaryValue);
                Assert.AreEqual(42.0, firstReads.AnalogValue);
                Assert.AreEqual(false, secondReads.BinaryValue);
                Assert.AreEqual(7.0, secondReads.AnalogValue);

                await channel.Operate(second, CommandMode.DirectOperate, LatchOn()).WaitAsync(WaitTimeout);
                Assert.AreEqual((ushort)0, (await secondControls.Received.WaitAsync(WaitTimeout)).Index);
                Assert.IsFalse(firstControls.Received.IsCompleted);

                channel.Shutdown();
                server.Shutdown();
            }
            finally
            {
                runtime.Shutdown();
            }
        }

        // add an outstation at `address` whose binary and analog inputs 0 have the values given
        static Outstation AddOutstation(OutstationChannelBuilder builder, ushort address, OutstationApplication application, bool binary, double analog)
        {
            var outstation = builder.AddOutstation(
                new OutstationConfig(address, MasterAddress),
                new DatabaseConfig(EventBufferConfig.NoEvents()),
                application
            );
            outstation.Transaction(db =>
            {
                var online = new Flags(Flag.Online);
                db.AddBinaryInput(0, EventClass.None, new BinaryInputConfig());
                db.AddAnalogInput(0, EventClass.None, new AnalogInputConfig());
                db.UpdateBinaryInput(new BinaryInput(0, binary, online, Timestamp.InvalidTimestamp()), UpdateOptions.DetectEvent());
                db.UpdateAnalogInput(new AnalogInput(0, analog, online, Timestamp.InvalidTimestamp()), UpdateOptions.DetectEvent());
            });
            return outstation;
        }

        static ReadRequest Class0()
        {
            var request = new ReadRequest();
            request.AddClasses(true, false, false, false);
            return request;
        }

        // a latch on at index 0
        static CommandSet LatchOn()
        {
            var commands = new CommandSet();
            commands.AddG12V1U16(0, new Group12Var1(new ControlCode(TripCloseCode.Nul, false, OpType.LatchOn), 1, 1000, 2000));
            return commands;
        }
    }
}
