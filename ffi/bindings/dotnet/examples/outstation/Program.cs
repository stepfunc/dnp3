// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

using System;
using dnp3;

class ExampleOutstation
{
    const ushort OutstationAddress = 1024;
    const ushort MasterAddress = 1;
    const string TcpEndpoint = "127.0.0.1:20000";
    const string TlsEndpoint = "127.0.0.1:20001";
    const string UdpLocalAddress = "127.0.0.1";
    const ushort UdpLocalPort = 20000;
    const string UdpRemoteEndpoint = "127.0.0.1:20001";
    const string SerialPortPath = "/dev/ttyS0";
    const string TlsDomain = "test.com";
    const string CaCert = "./certs/ca_chain/ca_cert.pem";
    const string CaEntityCert = "./certs/ca_chain/entity2_cert.pem";
    const string CaEntityKey = "./certs/ca_chain/entity2_key.pem";
    const string SelfSignedPeerCert = "./certs/self_signed/entity1_cert.pem";
    const string SelfSignedEntityCert = "./certs/self_signed/entity2_cert.pem";
    const string SelfSignedEntityKey = "./certs/self_signed/entity2_key.pem";
    // number of points of each type in the example's database
    const ushort PointCount = 10;

    public static int Main(string[] args)
    {
        // the connection type plus an optional endpoint (TCP/TLS), remote endpoint (UDP) or serial port
        var argument = args.Length == 2 ? args[1] : null;
        Action<Runtime> run = args.Length < 1 || args.Length > 2 ? null : args[0] switch
        {
            "tcp-server" => runtime => RunServer(runtime, argument ?? TcpEndpoint, null),
            "tcp-client" => runtime => RunTcpClient(runtime, argument ?? TcpEndpoint),
            "udp" => runtime => RunUdp(runtime, argument ?? UdpRemoteEndpoint),
            "serial" => runtime => RunSerial(runtime, argument ?? SerialPortPath),
            "tls-ca" => runtime => RunServer(runtime, argument ?? TlsEndpoint, GetCaTlsConfig()),
            "tls-self-signed" => runtime => RunServer(runtime, argument ?? TlsEndpoint, GetSelfSignedTlsConfig()),
            _ => null,
        };
        if (run == null)
        {
            Console.WriteLine("Usage: outstation <tcp-server|tcp-client|udp|serial|tls-ca|tls-self-signed> [endpoint|serial-port]");
            return 1;
        }

        // Initialize logging with the default configuration
        Logging.Configure(new LoggingConfig(), new ConsoleLogger());

        var runtime = new Runtime(new RuntimeConfig { NumCoreThreads = 4 });
        try
        {
            run(runtime);
            return 0;
        }
        catch (Exception ex)
        {
            Console.WriteLine($"Error: {ex.Message}");
            return 1;
        }
        finally
        {
            // shuts down the server and outstation
            runtime.Shutdown();
        }
    }

    private static void RunTcpClient(Runtime runtime, string endpoint)
    {
        var (host, port) = SplitEndpoint(endpoint);
        // ANCHOR: create_tcp_client
        var client = new TcpClientConfig(new EndpointList(host, port));
        var builder = new OutstationChannelBuilder();
        var outstation = AddOutstation(builder);
        var channel = OutstationChannel.CreateTcpClient(runtime, client, builder, new LogListener("client"));
        // ANCHOR_END: create_tcp_client

        RunOutstation(channel, outstation);
    }

    private static void RunUdp(Runtime runtime, string remoteEndpoint)
    {
        var (host, port) = SplitEndpoint(remoteEndpoint);
        // ANCHOR: create_udp
        var config = new OutstationUdpConfig(UdpLocalAddress, UdpLocalPort, host, port);

        var builder = new OutstationChannelBuilder();
        var outstation = AddOutstation(builder);
        var channel = OutstationChannel.CreateUdp(runtime, config, builder);
        // ANCHOR_END: create_udp

        RunOutstation(channel, outstation);
    }

    private static void RunSerial(Runtime runtime, string path)
    {
        // ANCHOR: create_serial_server
        var port = new SerialPortConfig(path, new SerialSettings()); // 9600 8N1, no flow control
        var builder = new OutstationChannelBuilder();
        var outstation = AddOutstation(builder);
        var channel = OutstationChannel.CreateSerial(runtime, port, builder, new LogListener("port"));
        // ANCHOR_END: create_serial_server

        RunOutstation(channel, outstation);
    }

    // run a TLS server, or a TCP server if `tls` is null
    private static void RunServer(Runtime runtime, string endpoint, TlsServerConfig tls)
    {
        var (host, port) = SplitEndpoint(endpoint);
        // ANCHOR: create_tcp_server
        var tcp = new TcpServerConfig(host, port);
        var serverBuilder = new OutstationServerBuilder(tcp, LinkErrorMode.Close);
        // ANCHOR_END: create_tcp_server

        // ANCHOR: tcp_server_add_outstation
        var builder = new OutstationChannelBuilder();
        var outstation = AddOutstation(builder);
        var channel = serverBuilder.AddChannel(
            builder,
            AddressFilter.Any(),
            new LogListener("connection")
        );
        // ANCHOR_END: tcp_server_add_outstation

        var server = StartServer(runtime, serverBuilder, tls);
        try
        {
            RunOutstation(channel, outstation);
        }
        finally
        {
            // shutting the server down here also keeps it referenced (not finalized) while the console loop runs
            server.Shutdown();
        }
    }

    private static OutstationServer StartServer(Runtime runtime, OutstationServerBuilder serverBuilder, TlsServerConfig config)
    {
        if (config != null)
        {
            // ANCHOR: create_tls_server
            var tlsServer = OutstationServer.StartTls(runtime, serverBuilder, config);
            // ANCHOR_END: create_tls_server
            return tlsServer;
        }
        // ANCHOR: tcp_server_bind
        var server = OutstationServer.StartTcp(runtime, serverBuilder);
        // ANCHOR_END: tcp_server_bind
        return server;
    }

    // the example's one outstation, added to the channel the builder builds, with its points
    private static Outstation AddOutstation(OutstationChannelBuilder builder)
    {
        // ANCHOR: outstation_builder
        // override the default application decoding level of the channel
        builder.SetDecodeLevel(DecodeLevel.Nothing().WithApplication(AppDecodeLevel.ObjectValues));

        // fails only if the channel already has an outstation with this address
        var outstation = builder.AddOutstation(
            GetOutstationConfig(),
            new DatabaseConfig(GetEventBufferConfig()),
            // customizable interface that controls outstation behavior and processes controls
            new ExampleOutstationApplication()
        );
        // ANCHOR_END: outstation_builder

        // ANCHOR: database_init
        // add the points before the channel is enabled
        outstation.Transaction(InitializeDatabase);
        // ANCHOR_END: database_init
        return outstation;
    }

    private static OutstationConfig GetOutstationConfig()
    {
        // ANCHOR: outstation_config
        // create an outstation configuration with default values
        var config = new OutstationConfig(
            // outstation address
            OutstationAddress,
            // master address
            MasterAddress
        );
        // unsolicited responses are off by default
        config.SetSupportUnsolicited(true);
        // ANCHOR_END: outstation_config
        return config;
    }

    // ANCHOR: event_buffer_config
    private static EventBufferConfig GetEventBufferConfig()
    {
        return new EventBufferConfig(
            50, // class 1
            20, // class 2
            10  // class 3
        );
    }
    // ANCHOR_END: event_buffer_config

    private static TlsServerConfig GetCaTlsConfig()
    {
        // ANCHOR: tls_ca_chain_config
        var config = TlsServerConfig.TrustCa(
            TlsDomain,
            CaCert,
            new TlsIdentityFiles(CaEntityCert, CaEntityKey),
            MinTlsVersion.V12
        );
        // ANCHOR_END: tls_ca_chain_config
        return config;
    }

    private static TlsServerConfig GetSelfSignedTlsConfig()
    {
        // ANCHOR: tls_self_signed_config
        var config = TlsServerConfig.PinCertificate(
            SelfSignedPeerCert,
            new TlsIdentityFiles(SelfSignedEntityCert, SelfSignedEntityKey),
            MinTlsVersion.V12
        );
        // ANCHOR_END: tls_self_signed_config
        return config;
    }

    // Add the example's points and attributes to the database
    private static void InitializeDatabase(Database db)
    {
        // ANCHOR: database_init_transaction
        // initialize PointCount points of each type
        for (ushort i = 0; i < PointCount; i++)
        {
            // you can explicitly specify the configuration for each point ...
            db.AddBinaryInput(i, EventClass.Class1,
                new BinaryInputConfig(StaticBinaryInputVariation.Group1Var1, EventBinaryInputVariation.Group2Var2)
            );
            // ... or just use the defaults
            db.AddDoubleBitBinaryInput(i, EventClass.Class1, new DoubleBitBinaryInputConfig());
            db.AddBinaryOutputStatus(i, EventClass.Class1, new BinaryOutputStatusConfig());
            db.AddCounter(i, EventClass.Class1, new CounterConfig());
            db.AddFrozenCounter(i, EventClass.Class1, new FrozenCounterConfig());
            db.AddAnalogInput(i, EventClass.Class1,
                new AnalogInputConfig(StaticAnalogInputVariation.Group30Var1, EventAnalogInputVariation.Group32Var1, 0.0)
            );
            db.AddAnalogOutputStatus(i, EventClass.Class1, new AnalogOutputStatusConfig());
            db.AddOctetString(i, EventClass.Class1);
        }

        // define device attributes made available to the master
        db.DefineStringAttr(0, false, AttributeVariations.DeviceManufacturersName, "Step Function I/O");
        db.DefineStringAttr(0, true, AttributeVariations.UserAssignedLocation, "Bend, OR");
        // ANCHOR_END: database_init_transaction
    }

    // run the same logic regardless of the connection type
    private static void RunOutstation(OutstationChannel channel, Outstation outstation)
    {
        // a channel starts disabled, whatever it runs on: let it communicate
        channel.Enable();

        var binaryInputValue = false;
        var doubleBitBinaryInputValue = DoubleBit.DeterminedOff;
        var binaryOutputStatusValue = false;
        var analogInputValue = 0.0;
        var analogOutputStatusValue = 0.0;
        var online = new Flags(Flag.Online);
        var detectEvent = UpdateOptions.DetectEvent();

        PrintHelp();

        // exit on "x" or at the end of input
        while (true)
        {
            var line = Console.ReadLine();
            if (line == null || line == "x")
            {
                return;
            }

            if (line == "help")
            {
                PrintHelp();
            }
            else if (line == "enable")
            {
                channel.Enable();
            }
            else if (line == "disable")
            {
                channel.Disable();
            }
            else if (line == "bi")
            {
                binaryInputValue = !binaryInputValue;
                outstation.Transaction(db =>
                    db.UpdateBinaryInput(new BinaryInput(7, binaryInputValue, online, Now()), detectEvent)
                );
            }
            else if (line == "dbbi")
            {
                doubleBitBinaryInputValue = doubleBitBinaryInputValue == DoubleBit.DeterminedOff ? DoubleBit.DeterminedOn : DoubleBit.DeterminedOff;
                outstation.Transaction(db =>
                    db.UpdateDoubleBitBinaryInput(new DoubleBitBinaryInput(7, doubleBitBinaryInputValue, online, Now()), detectEvent)
                );
            }
            else if (line == "bos")
            {
                binaryOutputStatusValue = !binaryOutputStatusValue;
                outstation.Transaction(db =>
                    db.UpdateBinaryOutputStatus(new BinaryOutputStatus(7, binaryOutputStatusValue, online, Now()), detectEvent)
                );
            }
            else if (line == "co")
            {
                outstation.Transaction(db =>
                {
                    // read the counter, which a freeze may have cleared
                    var value = db.GetCounter(7).Value;
                    db.UpdateCounter(new Counter(7, unchecked(value + 1), online, Now()), detectEvent);
                });
            }
            else if (line == "fco")
            {
                outstation.Transaction(db =>
                {
                    // read the frozen counter, which a freeze may have changed
                    var value = db.GetFrozenCounter(7).Value;
                    db.UpdateFrozenCounter(new FrozenCounter(7, unchecked(value + 1), online, Now()), detectEvent);
                });
            }
            else if (line == "ai")
            {
                analogInputValue += 1.0;
                outstation.Transaction(db =>
                    db.UpdateAnalogInput(new AnalogInput(7, analogInputValue, online, Now()), detectEvent)
                );
            }
            else if (line == "aif")
            {
                outstation.Transaction(db =>
                    db.UpdateFlags(7, UpdateFlagsType.AnalogInput, new Flags(Flag.CommLost), Now(), detectEvent)
                );
            }
            else if (line == "aos")
            {
                analogOutputStatusValue += 1.0;
                outstation.Transaction(db =>
                    db.UpdateAnalogOutputStatus(new AnalogOutputStatus(7, analogOutputStatusValue, online, Now()), detectEvent)
                );
            }
            else if (line == "os")
            {
                outstation.Transaction(db =>
                    db.UpdateOctetString(7, System.Text.Encoding.ASCII.GetBytes("Hello"), detectEvent)
                );
            }
            else
            {
                Console.WriteLine($"unknown command: {line}");
            }
        }
    }

    private static void PrintHelp()
    {
        Console.WriteLine("Commands (each updates the point at index 7):");
        Console.WriteLine("  help - print this list");
        Console.WriteLine("  x - exit");
        Console.WriteLine("  enable - enable the channel");
        Console.WriteLine("  disable - disable the channel");
        Console.WriteLine("  bi - toggle binary input");
        Console.WriteLine("  dbbi - toggle double bit binary input");
        Console.WriteLine("  bos - toggle binary output status");
        Console.WriteLine("  co - increment counter");
        Console.WriteLine("  fco - increment frozen counter");
        Console.WriteLine("  ai - increment analog input");
        Console.WriteLine("  aif - set analog input flag to COMM_LOST");
        Console.WriteLine("  aos - increment analog output status");
        Console.WriteLine("  os - set octet string to 'Hello'");
    }

    class ConsoleLogger : ILogger
    {
        public void OnMessage(LogLevel level, string message)
        {
            Console.Write(message);
        }
    }

    // the methods that aren't implemented keep their default behavior
    class ExampleOutstationApplication : IOutstationApplication
    {
        // ANCHOR: time_sync
        // ask the master for the time as soon as it connects
        private bool needTime = true;

        public ApplicationIin GetApplicationIin()
        {
            return new ApplicationIin { NeedTime = needTime };
        }

        public UtcTimestamp GetCurrentTime()
        {
            // the system time, which a READ of the time reports; a device without a clock returns an invalid time
            return UtcTimestamp.Valid((ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
        }

        public WriteTimeResult WriteAbsoluteTime(ulong time)
        {
            // a real device sets its clock here, and sets NeedTime again when its clock drifts
            Console.WriteLine($"write absolute time: {time}");
            needTime = false;
            return WriteTimeResult.Ok;
        }
        // ANCHOR_END: time_sync

        // ANCHOR: freeze
        public FreezeResult FreezeCountersAll(FreezeType freezeType, DatabaseHandle database)
        {
            return FreezeCounters(0, PointCount - 1, freezeType, database);
        }

        public FreezeResult FreezeCountersRange(ushort start, ushort stop, FreezeType freezeType, DatabaseHandle database)
        {
            return FreezeCounters(start, Math.Min((int)stop, PointCount - 1), freezeType, database);
        }

        // freezing at a time and interval isn't supported: the default implementations reject it

        private static FreezeResult FreezeCounters(int start, int stop, FreezeType freezeType, DatabaseHandle database)
        {
            var clear = freezeType == FreezeType.FreezeAndClear;
            Console.WriteLine($"freeze counters {start} to {stop} (clear: {(clear ? "true" : "false")})");
            database.Transaction(db =>
            {
                for (var i = start; i <= stop; i++)
                {
                    var index = (ushort)i;
                    try
                    {
                        var counter = db.GetCounter(index);
                        var time = Now();
                        db.UpdateFrozenCounter(new FrozenCounter(index, counter.Value, counter.Flags, time), UpdateOptions.DetectEvent());
                        if (clear)
                        {
                            db.UpdateCounter(new Counter(index, 0, counter.Flags, time), UpdateOptions.DetectEvent());
                        }
                    }
                    catch (ParamException)
                    {
                        // skip a point the database doesn't have (yet): an exception must not escape the callback
                    }
                }
            });
            return FreezeResult.Ok;
        }
        // ANCHOR_END: freeze

        // ANCHOR: save_changes
        public bool SupportWriteAnalogDeadBands()
        {
            return true;
        }

        public void BeginWriteAnalogDeadBands()
        {
            Console.WriteLine("begin writing analog dead-bands");
        }

        public void WriteAnalogDeadBand(ushort index, double deadBand)
        {
            Console.WriteLine($"change analog dead-band {index} to {deadBand}");
        }

        public void EndWriteAnalogDeadBands()
        {
            Console.WriteLine("end writing analog dead-bands: save them here");
        }

        public bool SupportAssignClass()
        {
            return true;
        }

        public void BeginAssignClass()
        {
            Console.WriteLine("begin assigning classes");
        }

        public void AssignClassAll(PointType pointType, EventClass pointClass)
        {
            Console.WriteLine($"assign class {pointClass} to all {pointType} points");
        }

        public void AssignClassRange(PointType pointType, ushort start, ushort stop, EventClass pointClass)
        {
            Console.WriteLine($"assign class {pointClass} to {pointType} points {start} to {stop}");
        }

        public void EndAssignClass()
        {
            Console.WriteLine("end assigning classes: save them here");
        }

        public bool WriteStringAttr(byte set, byte variation, StringAttr attrType, string value)
        {
            Console.WriteLine($"write device attribute: {attrType} set={set} variation={variation} value={value}");
            // accept the value: a device would check it and save it here
            return true;
        }
        // ANCHOR_END: save_changes

        // ANCHOR: control_handler
        public CommandStatus SelectG12v1(Group12Var1 control, ushort index, DatabaseHandle database)
        {
            if (index < PointCount && (control.Code.OpType == OpType.LatchOn || control.Code.OpType == OpType.LatchOff))
            {
                return CommandStatus.Success;
            }
            else
            {
                return CommandStatus.NotSupported;
            }
        }

        public CommandStatus OperateG12v1(Group12Var1 control, ushort index, OperateType opType, DatabaseHandle database)
        {
            Console.WriteLine($"operate {control.Code.OpType} on binary output {index} via {opType}");
            if (index < PointCount && (control.Code.OpType == OpType.LatchOn || control.Code.OpType == OpType.LatchOff))
            {
                var status = (control.Code.OpType == OpType.LatchOn);
                database.Transaction(db =>
                    db.UpdateBinaryOutputStatus(new BinaryOutputStatus(index, status, new Flags(Flag.Online), Now()), UpdateOptions.DetectEvent())
                );
                return CommandStatus.Success;
            }
            else
            {
                return CommandStatus.NotSupported;
            }
        }

        public CommandStatus SelectG41v1(int value, ushort index, DatabaseHandle database)
        {
            return SelectAnalogOutput(index);
        }

        public CommandStatus OperateG41v1(int value, ushort index, OperateType opType, DatabaseHandle database)
        {
            return OperateAnalogOutput(value, index, database);
        }

        public CommandStatus SelectG41v2(short value, ushort index, DatabaseHandle database)
        {
            return SelectAnalogOutput(index);
        }

        public CommandStatus OperateG41v2(short value, ushort index, OperateType opType, DatabaseHandle database)
        {
            return OperateAnalogOutput(value, index, database);
        }

        public CommandStatus SelectG41v3(float value, ushort index, DatabaseHandle database)
        {
            return SelectAnalogOutput(index);
        }

        public CommandStatus OperateG41v3(float value, ushort index, OperateType opType, DatabaseHandle database)
        {
            return OperateAnalogOutput(value, index, database);
        }

        public CommandStatus SelectG41v4(double value, ushort index, DatabaseHandle database)
        {
            return SelectAnalogOutput(index);
        }

        public CommandStatus OperateG41v4(double value, ushort index, OperateType opType, DatabaseHandle database)
        {
            return OperateAnalogOutput(value, index, database);
        }

        private CommandStatus SelectAnalogOutput(ushort index)
        {
            return index < PointCount ? CommandStatus.Success : CommandStatus.NotSupported;
        }

        private CommandStatus OperateAnalogOutput(double value, ushort index, DatabaseHandle database)
        {
            if (index < PointCount)
            {
                database.Transaction(db =>
                    db.UpdateAnalogOutputStatus(new AnalogOutputStatus(index, value, new Flags(Flag.Online), Now()), UpdateOptions.DetectEvent())
                );
                return CommandStatus.Success;
            }
            else
            {
                return CommandStatus.NotSupported;
            }
        }
        // ANCHOR_END: control_handler
    }

    // Logs each state change of a connection, client or serial port
    class LogListener : IConnectionStateListener, IClientStateListener, IPortStateListener
    {
        private readonly string name;

        public LogListener(string name)
        {
            this.name = name;
        }

        public void OnChange(ConnectionState state)
        {
            Console.WriteLine($"{name} state: {state}");
        }

        public void OnChange(ClientState state)
        {
            Console.WriteLine($"{name} state: {state}");
        }

        public void OnChange(PortState state)
        {
            Console.WriteLine($"{name} state: {state}");
        }
    }

    // split "host:port" at the last ':', since the bindings take the host and port separately, and an
    // IPv6 address without its brackets
    private static (string, ushort) SplitEndpoint(string endpoint)
    {
        var colon = endpoint.LastIndexOf(':');
        if (colon < 0 || !ushort.TryParse(endpoint.Substring(colon + 1), out var port))
        {
            throw new FormatException($"invalid endpoint '{endpoint}', expected host:port");
        }
        var host = endpoint.Substring(0, colon);
        if (host.StartsWith('[') && host.EndsWith(']'))
        {
            host = host.Substring(1, host.Length - 2);
        }
        return (host, port);
    }

    private static Timestamp Now()
    {
        return Timestamp.SynchronizedTimestamp((ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
    }
}
