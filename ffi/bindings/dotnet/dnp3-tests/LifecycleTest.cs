// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

using System;
using System.Collections.Generic;
using System.Net;
using System.Net.Sockets;
using System.Runtime.CompilerServices;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.VisualStudio.TestTools.UnitTesting;
using dnp3;

namespace dnp3_tests
{
    // Lifetime and shutdown behavior of the handle classes, through the .NET bindings. Each wait
    // is bounded, so a call that never returns fails its test instead of hanging the run.
    [TestClass]
    public class LifecycleTest
    {
        internal const ushort OutstationAddress = 1024;
        const ushort MasterAddress = 1;
        internal static readonly TimeSpan WaitTimeout = TimeSpan.FromSeconds(10);
        // nothing listens here, so a channel to it stays disconnected
        const ushort UnusedPort = 20139;

        internal static Runtime CreateRuntime() => new Runtime(new RuntimeConfig { NumCoreThreads = 2 });

        const string Host = "127.0.0.1";

        static AssociationConfig AssociationConfig() =>
            // no startup integrity poll or unsolicited setup, so only the test's own requests are made
            SmokeTest.QuietAssociation();

        // a builder with one outstation at `address`, and the outstation
        static (OutstationChannelBuilder Builder, Outstation Outstation) CreateBuilder(ushort address, IOutstationApplication application = null)
        {
            var builder = new OutstationChannelBuilder();
            return (builder, AddOutstation(builder, address, application));
        }

        static Outstation AddOutstation(OutstationChannelBuilder builder, ushort address, IOutstationApplication application = null) =>
            builder.AddOutstation(
                new OutstationConfig(address, MasterAddress),
                new DatabaseConfig(EventBufferConfig.NoEvents()),
                application ?? new SmokeTest.OutstationApplication());

        // a channel of one outstation, added to `serverBuilder` and enabled: one starts disabled
        internal static (OutstationChannel Channel, Outstation Outstation) AddChannel(OutstationServerBuilder serverBuilder, ushort address, IOutstationApplication application = null)
        {
            var (builder, outstation) = CreateBuilder(address, application);
            var channel = serverBuilder.AddChannel(builder, AddressFilter.Any(), dnp3.functional.ConnectionStateListener.create(state => { }));
            channel.Enable();
            return (channel, outstation);
        }

        // a builder of a server on a port the OS assigns
        internal static OutstationServerBuilder ServerBuilder() =>
            new OutstationServerBuilder(new TcpServerConfig(Host, 0), LinkErrorMode.Close);

        static void AddBinaryInput(Outstation outstation) =>
            outstation.Transaction(db =>
            {
                db.AddBinaryInput(0, EventClass.None, new BinaryInputConfig());
                db.UpdateBinaryInput(new BinaryInput(0, true, new Flags(Flag.Online), Timestamp.InvalidTimestamp()), UpdateOptions.DetectEvent());
            });

        static MasterChannel CreateChannel(Runtime runtime, ushort port, Action<ClientState> listener) =>
            CreateChannel(runtime, port, dnp3.functional.ClientStateListener.create(listener));

        internal static MasterChannel CreateChannel(Runtime runtime, ushort port, IClientStateListener listener)
        {
            return MasterChannel.CreateTcpClient(
                runtime,
                new TcpClientConfig(new EndpointList(Host, port)),
                new MasterChannelConfig(MasterAddress),
                listener);
        }

        internal static AssociationId AddAssociation(MasterChannel channel, ushort address, IReadHandler handler) =>
            channel.AddAssociation(
                address,
                AssociationConfig(),
                handler,
                new SmokeTest.MasterApplication());

        static ReadRequest Class0()
        {
            var request = new ReadRequest();
            request.AddClasses(true, false, false, false);
            return request;
        }

        static void AssertParamError(ParamError expected, Action call)
        {
            var e = Assert.ThrowsException<ParamException>(call);
            Assert.AreEqual(expected, e.error);
        }

        class FileReader : IFileReader
        {
            public int Aborts;

            public bool Opened(uint size) => true;
            public bool BlockReceived(uint blockNum, ICollection<byte> data) => true;
            public void Aborted(FileError error) => Interlocked.Increment(ref Aborts);
            public void Completed() { }
        }

        class ConnectionHandler : IConnectionHandler
        {
            public void Accept(string remoteAddr, AcceptHandler acceptor) { }
            public void Start(string remoteAddr, MasterChannel channel) { }
            public void AcceptWithLinkId(string remoteAddr, ushort source, ushort destination, IdentifiedLinkHandler acceptor) { }
            public void StartWithLinkId(string remoteAddr, ushort source, ushort destination, MasterChannel channel) { }
        }

        // retries until `port` can be bound, which needs every listener on it to be closed
        static async Task AwaitPortReleased(int port)
        {
            var deadline = DateTime.UtcNow + WaitTimeout;
            while (true)
            {
                try
                {
                    var listener = new TcpListener(IPAddress.Loopback, port);
                    listener.Start();
                    listener.Stop();
                    return;
                }
                catch (SocketException)
                {
                    if (DateTime.UtcNow > deadline) Assert.Fail($"port {port} is still bound");
                    await Task.Delay(50);
                }
            }
        }

        // catches a Shutdown() that isn't wired to the channel, and a request queued after the
        // shutdown instead of being refused
        [TestMethod]
        [Timeout(60000)]
        public void ShutDownChannelFailsLaterCalls()
        {
            var runtime = CreateRuntime();
            try
            {
                var channel = CreateChannel(runtime, UnusedPort, state => { });
                var association = AddAssociation(channel, OutstationAddress, new SmokeTest.ReadHandler());

                channel.Shutdown();
                channel.Shutdown();

                // these never fail: after a shutdown they do nothing
                channel.Enable();
                channel.Disable();
                channel.SetDecodeLevel(DecodeLevel.Nothing());
                AssertParamError(ParamError.Shutdown, () => channel.Read(association, Class0()));
            }
            finally
            {
                runtime.Shutdown();
            }
        }

        // catches a blocking call that is refused at entry with RuntimeDestroyed instead of
        // behaving as shut down, a request queued on a closed queue instead of refused, and a blocking
        // call whose future uses a Tokio timer (it panics after the teardown, aborting the process)
        [TestMethod]
        [Timeout(60000)]
        public void ObjectsBehaveAsShutDownAfterRuntimeShutdown()
        {
            var runtime = CreateRuntime();
            var channel = CreateChannel(runtime, UnusedPort, state => { });
            var association = AddAssociation(channel, OutstationAddress, new SmokeTest.ReadHandler());
            var poll = channel.AddPoll(association, Class0(), TimeSpan.FromSeconds(60));
            var udpChannel = MasterChannel.CreateUdp(runtime, new MasterUdpConfig(Host, 0), new MasterChannelConfig(MasterAddress));
            var serverBuilder = ServerBuilder();
            var station = AddChannel(serverBuilder, OutstationAddress);
            var server = OutstationServer.StartTcp(runtime, serverBuilder);

            runtime.Shutdown();

            // these need no runtime, and do nothing now
            channel.Enable();
            channel.Disable();
            channel.SetDecodeLevel(DecodeLevel.Nothing());
            // every blocking method of the master channel
            AssertParamError(ParamError.Shutdown, () => AddAssociation(channel, 1025, new SmokeTest.ReadHandler()));
            AssertParamError(ParamError.Shutdown, () => udpChannel.AddUdpAssociation(
                OutstationAddress,
                Host,
                20132,
                AssociationConfig(),
                new SmokeTest.ReadHandler(),
                new SmokeTest.MasterApplication()));
            AssertParamError(ParamError.Shutdown, () => channel.RemoveAssociation(association));
            AssertParamError(ParamError.Shutdown, () => channel.AddPoll(association, Class0(), TimeSpan.FromSeconds(60)));
            AssertParamError(ParamError.Shutdown, () => channel.RemovePoll(poll));

            // a refused file read fails synchronously and never reports an abort
            var reader = new FileReader();
            AssertParamError(ParamError.Shutdown, () => channel.ReadFile(association, "file.txt", FileReadConfig.Defaults(), reader));
            Assert.AreEqual(0, reader.Aborts);

            // async requests and a demanded poll are refused synchronously too
            AssertParamError(ParamError.Shutdown, () => channel.DemandPoll(poll));
            AssertParamError(ParamError.Shutdown, () => channel.Read(association, Class0()));

            // the outstation channel, and its outstation
            station.Channel.Enable();
            station.Channel.Disable();
            station.Channel.SetDecodeLevel(DecodeLevel.Nothing());
            AddBinaryInput(station.Outstation);

            // nothing new can be created
            AssertParamError(ParamError.RuntimeDestroyed, () => CreateChannel(runtime, UnusedPort, state => { }));

            // catches a create that leaves its builder usable when it finds the runtime gone
            var (builder, _) = CreateBuilder(OutstationAddress);
            var client = new TcpClientConfig(new EndpointList(Host, UnusedPort));
            var listener = dnp3.functional.ClientStateListener.create(state => { });
            AssertParamError(ParamError.RuntimeDestroyed, () => OutstationChannel.CreateTcpClient(runtime, client, builder, listener));
            AssertParamError(ParamError.Consumed, () => AddOutstation(builder, 1025));

            channel.Shutdown();
            station.Channel.Shutdown();
            server.Shutdown();
            runtime.SetShutdownTimeout(TimeSpan.FromSeconds(1));
            runtime.Shutdown();
        }

        // catches a Shutdown() that waits for calls already in progress, which here would wait for
        // a read handler that is only released after Shutdown() returns
        [TestMethod]
        [Timeout(60000)]
        public async Task ShutdownOverlapsACallInProgress()
        {
            var runtime = CreateRuntime();
            try
            {
                var serverBuilder = ServerBuilder();
                AddBinaryInput(AddChannel(serverBuilder, OutstationAddress).Outstation);
                var server = OutstationServer.StartTcp(runtime, serverBuilder);

                var entered = new ManualResetEventSlim();
                var release = new ManualResetEventSlim();
                // whether the handler was released rather than giving up; bounded so a broken
                // shutdown can't hang the run
                var released = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                var blocking = new SmokeTest.ReadHandler
                {
                    OnBinaryInput = () =>
                    {
                        entered.Set();
                        released.TrySetResult(release.Wait(WaitTimeout));
                    }
                };
                var connected = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                var channel = CreateChannel(runtime, server.GetLocalPort(), state =>
                {
                    if (state == ClientState.Connected) connected.TrySetResult(true);
                });
                var association = AddAssociation(channel, OutstationAddress, blocking);
                channel.Enable();
                await connected.Task.WaitAsync(WaitTimeout);

                // the master's task is held in the read handler
                _ = channel.Read(association, Class0());
                Assert.IsTrue(entered.Wait(WaitTimeout));
                // a call in progress: it waits for the master's task
                var starting = new ManualResetEventSlim();
                var inProgress = Task.Run(() =>
                {
                    try
                    {
                        starting.Set();
                        channel.AddPoll(association, Class0(), TimeSpan.FromSeconds(60));
                        return (ParamError?)null;
                    }
                    catch (ParamException e)
                    {
                        return e.error;
                    }
                });

                Assert.IsTrue(starting.Wait(WaitTimeout));
                // the call publishes its request on its own thread, without a worker, so by now
                // it's queued behind the read that the handler is holding
                await Task.Delay(200);

                channel.Shutdown();
                AssertParamError(ParamError.Shutdown, () => channel.RemoveAssociation(association));
                channel.Shutdown();

                release.Set();
                Assert.AreEqual(ParamError.Shutdown, await inProgress.WaitAsync(WaitTimeout));
                // a shutdown that waited for the call could only return once the handler gave up
                Assert.IsTrue(await released.Task.WaitAsync(WaitTimeout));
                server.Shutdown();
            }
            finally
            {
                runtime.Shutdown();
            }
        }

        // catches server shutdowns that keep the listener open, a wrong port reported for a server bound
        // to port 0, and a port that a shutdown clears
        [TestMethod]
        [Timeout(60000)]
        public async Task ServerShutdown()
        {
            var runtime = CreateRuntime();
            try
            {
                var serverBuilder = ServerBuilder();
                var station = AddChannel(serverBuilder, OutstationAddress);
                var outstationServer = OutstationServer.StartTcp(runtime, serverBuilder);
                var masterServer = MasterServer.StartTcp(runtime, new TcpServerConfig(Host, 0), new LinkIdConfig(), new ConnectionHandler());
                var outstationPort = outstationServer.GetLocalPort();
                var masterPort = masterServer.GetLocalPort();
                Assert.AreNotEqual(outstationPort, masterPort);
                foreach (var port in new[] { outstationPort, masterPort })
                {
                    using var client = new System.Net.Sockets.TcpClient();
                    await client.ConnectAsync(IPAddress.Loopback, port);
                }

                station.Channel.Shutdown();
                station.Channel.Shutdown();
                outstationServer.Shutdown();
                outstationServer.Shutdown();
                masterServer.Shutdown();
                masterServer.Shutdown();

                Assert.AreEqual(outstationPort, outstationServer.GetLocalPort());
                Assert.AreEqual(masterPort, masterServer.GetLocalPort());
                await AwaitPortReleased(outstationPort);
                await AwaitPortReleased(masterPort);
            }
            finally
            {
                runtime.Shutdown();
            }
        }

        internal class Connected : IClientStateListener
        {
            readonly ManualResetEventSlim connected = new ManualResetEventSlim();

            public void OnChange(ClientState state)
            {
                if (state == ClientState.Connected) connected.Set();
            }

            public void Wait() => Assert.IsTrue(connected.Wait(WaitTimeout), "the master didn't connect");
        }

        // what a program holds of a connected master and outstation, and the callbacks it gave them,
        // which only native code holds
        class Connection
        {
            public MasterChannel Master;
            public OutstationServer Server;
            public (OutstationChannel Channel, Outstation Outstation) Station;
            public WeakReference[] Callbacks;
        }

        // not inlined, so that no local of the test's keeps a callback alive
        [MethodImpl(MethodImplOptions.NoInlining)]
        static Connection Connect(Runtime runtime)
        {
            var application = new SmokeTest.OutstationApplication();
            var readHandler = new SmokeTest.ReadHandler();
            var masterApplication = new SmokeTest.MasterApplication();
            var listener = new Connected();

            var serverBuilder = ServerBuilder();
            var station = AddChannel(serverBuilder, OutstationAddress, application);
            var server = OutstationServer.StartTcp(runtime, serverBuilder);
            var channel = CreateChannel(runtime, server.GetLocalPort(), listener);
            channel.AddAssociation(OutstationAddress, AssociationConfig(), readHandler, masterApplication);
            channel.Enable();
            listener.Wait();

            return new Connection
            {
                Master = channel,
                Server = server,
                Station = station,
                Callbacks = new[] { new WeakReference(application), new WeakReference(readHandler), new WeakReference(masterApplication), new WeakReference(listener) }
            };
        }

        // catches a stopped channel, server or outstation that keeps the callbacks: in an application they
        // may refer to it, and then none would ever be collected
        [DataTestMethod]
        [DataRow(false)]
        [DataRow(true)]
        [Timeout(60000)]
        public void StoppedChannelsReleaseTheirCallbacks(bool stopRuntime)
        {
            var runtime = CreateRuntime();
            try
            {
                var connection = Connect(runtime);
                if (stopRuntime)
                {
                    runtime.Shutdown();
                }
                else
                {
                    connection.Master.Shutdown();
                    connection.Server.Shutdown();
                }

                var deadline = DateTime.UtcNow + WaitTimeout;
                foreach (var callback in connection.Callbacks)
                {
                    while (callback.IsAlive)
                    {
                        if (DateTime.UtcNow > deadline) Assert.Fail($"a {callback.Target?.GetType().Name} is still held");
                        GC.Collect();
                        GC.WaitForPendingFinalizers();
                        Thread.Sleep(10);
                    }
                }

                // these were held all along, and still work
                AddBinaryInput(connection.Station.Outstation);
                connection.Station.Channel.Shutdown();
                connection.Master.Shutdown();
                connection.Server.Shutdown();
            }
            finally
            {
                runtime.Shutdown();
            }
        }
    }
}
