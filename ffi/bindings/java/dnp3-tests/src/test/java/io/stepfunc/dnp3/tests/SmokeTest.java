// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package io.stepfunc.dnp3.tests;

import static org.joou.Unsigned.*;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import io.stepfunc.dnp3.*;
import io.stepfunc.dnp3.Runtime;
import java.time.Duration;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import org.joou.UByte;
import org.joou.UShort;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;

// Smoke test of the Java bindings: outstations and a master in one process, talking over TCP
// loopback. It checks that the library loads and that calls, callbacks and async completions
// cross the boundary: a class 0 read returns the outstation's values, and a direct operate
// reaches the outstation's control handler, on a channel of one outstation and of two.
class SmokeTest {
  static final String ENDPOINT = "127.0.0.1:20104";
  static final String MULTI_DROP_ENDPOINT = "127.0.0.1:20105";
  static final UShort OUTSTATION_ADDRESS = ushort(1024);
  static final UShort MASTER_ADDRESS = ushort(1);
  static final long WAIT_TIMEOUT_SECONDS = 10;

  static class Control {
    final UShort index;
    final Group12Var1 value;
    final OperateType operateType;

    Control(UShort index, Group12Var1 value, OperateType operateType) {
      this.index = index;
      this.value = value;
      this.operateType = operateType;
    }
  }

  static class TestOutstationApplication implements OutstationApplication {
    @Override
    public UShort getProcessingDelayMs() {
      return ushort(0);
    }

    @Override
    public WriteTimeResult writeAbsoluteTime(org.joou.ULong time) {
      return WriteTimeResult.NOT_SUPPORTED;
    }

    @Override
    public ApplicationIin getApplicationIin() {
      return new ApplicationIin();
    }

    @Override
    public RestartDelay coldRestart() {
      return RestartDelay.notSupported();
    }

    @Override
    public RestartDelay warmRestart() {
      return RestartDelay.notSupported();
    }
  }

  static class TestOutstationInformation implements OutstationInformation {
    @Override
    public void processRequestFromIdle(RequestHeader header) {}

    @Override
    public void broadcastReceived(FunctionCode functionCode, BroadcastAction action) {}

    @Override
    public void enterSolicitedConfirmWait(UByte ecsn) {}

    @Override
    public void solicitedConfirmTimeout(UByte ecsn) {}

    @Override
    public void solicitedConfirmReceived(UByte ecsn) {}

    @Override
    public void solicitedConfirmWaitNewRequest() {}

    @Override
    public void wrongSolicitedConfirmSeq(UByte ecsn, UByte seq) {}

    @Override
    public void unexpectedConfirm(boolean unsolicited, UByte seq) {}

    @Override
    public void enterUnsolicitedConfirmWait(UByte ecsn) {}

    @Override
    public void unsolicitedConfirmTimeout(UByte ecsn, boolean retry) {}

    @Override
    public void unsolicitedConfirmed(UByte ecsn) {}

    @Override
    public void clearRestartIin() {}
  }

  static class TestControlHandler implements ControlHandler {
    final CompletableFuture<Control> received = new CompletableFuture<>();

    @Override
    public void beginFragment() {}

    @Override
    public void endFragment(DatabaseHandle database) {}

    @Override
    public CommandStatus selectG12v1(Group12Var1 value, UShort index, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus operateG12v1(
        Group12Var1 value, UShort index, OperateType opType, DatabaseHandle database) {
      received.complete(new Control(index, value, opType));
      return CommandStatus.SUCCESS;
    }

    @Override
    public CommandStatus selectG41v1(int value, UShort index, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus operateG41v1(
        int value, UShort index, OperateType opType, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus selectG41v2(short value, UShort index, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus operateG41v2(
        short value, UShort index, OperateType opType, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus selectG41v3(float value, UShort index, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus operateG41v3(
        float value, UShort index, OperateType opType, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus selectG41v4(double value, UShort index, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }

    @Override
    public CommandStatus operateG41v4(
        double value, UShort index, OperateType opType, DatabaseHandle database) {
      return CommandStatus.NOT_SUPPORTED;
    }
  }

  // records binary input 0 and analog input 0; the read completes after the handler runs
  static class TestReadHandler implements ReadHandler {
    Boolean binaryValue;
    Double analogValue;

    @Override
    public synchronized void handleBinaryInput(HeaderInfo info, List<BinaryInput> values) {
      for (BinaryInput value : values) {
        if (value.index.intValue() == 0) {
          binaryValue = value.value;
        }
      }
    }

    @Override
    public synchronized void handleAnalogInput(HeaderInfo info, List<AnalogInput> values) {
      for (AnalogInput value : values) {
        if (value.index.intValue() == 0) {
          analogValue = value.value;
        }
      }
    }

    synchronized Boolean getBinaryValue() {
      return binaryValue;
    }

    synchronized Double getAnalogValue() {
      return analogValue;
    }
  }

  static class TestAssociationInformation implements AssociationInformation {
    @Override
    public void taskStart(TaskType taskType, FunctionCode functionCode, UByte seq) {}

    @Override
    public void taskSuccess(TaskType taskType, FunctionCode functionCode, UByte seq) {}

    @Override
    public void taskFail(TaskType taskType, TaskError error) {}

    @Override
    public void unsolicitedResponse(boolean isDuplicate, UByte seq) {}
  }

  // no startup integrity poll or unsolicited setup, so only the test's own requests are made
  static AssociationConfig quietAssociation() {
    AssociationConfig config = new AssociationConfig();
    config.setDisableUnsolClasses(EventClasses.none());
    config.setEnableUnsolClasses(EventClasses.none());
    config.setStartupIntegrityClasses(Classes.none());
    return config;
  }

  @Test
  @Timeout(60)
  void masterReadsAndOperatesOutstation() throws Exception {
    Runtime runtime = new Runtime(new RuntimeConfig().withNumCoreThreads(ushort(2)));
    try {
      OutstationServer server =
          OutstationServer.create(runtime, new TcpServer(ENDPOINT), LinkErrorMode.CLOSE);
      TestControlHandler controlHandler = new TestControlHandler();
      OutstationBuilder builder = new OutstationBuilder();
      // a write timeout is from 1 millisecond to 1 hour
      ParamException badTimeout =
          assertThrows(ParamException.class, () -> builder.setWriteTimeout(Duration.ZERO));
      assertEquals(ParamError.INVALID_TIMEOUT, badTimeout.error);
      builder.setWriteTimeout(Duration.ofSeconds(10));
      addOutstation(builder, OUTSTATION_ADDRESS, controlHandler, true, 42.0);
      OutstationChannel outstationChannel =
          server.addChannel(builder, AddressFilter.any(), state -> {});
      // the started channel took the builder: what's left only reports that it was consumed
      ParamException consumed =
          assertThrows(ParamException.class, () -> builder.setWriteTimeout(Duration.ofSeconds(10)));
      assertEquals(ParamError.CONSUMED, consumed.error);
      server.bind();
      // a channel starts disabled
      outstationChannel.enable();

      CompletableFuture<Void> connected = new CompletableFuture<>();
      TcpClient client = new TcpClient(new EndpointList(ENDPOINT));
      client.setListener(
          state -> {
            if (state == ClientState.CONNECTED) {
              connected.complete(null);
            }
          });
      MasterChannelConfig channelConfig = new MasterChannelConfig(MASTER_ADDRESS);
      channelConfig.setWriteTimeout(Duration.ofSeconds(10));
      MasterChannel channel = MasterChannel.startTcpClient(runtime, channelConfig, client);
      // the channel took the client: what's left only reports that it was consumed
      ParamException clientConsumed =
          assertThrows(ParamException.class, () -> client.setNoDelay(false));
      assertEquals(ParamError.CONSUMED, clientConsumed.error);
      // no startup integrity poll or unsolicited setup, so only the test's own requests are made
      TestReadHandler readHandler = new TestReadHandler();
      AssociationId association =
          channel.addAssociation(
              OUTSTATION_ADDRESS,
              quietAssociation(),
              readHandler,
              UtcTimestamp::invalid,
              new TestAssociationInformation());
      channel.enable();
      connected.get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);

      // a class 0 read returns the outstation's values
      readClass0(channel, association);
      assertEquals(Boolean.TRUE, readHandler.getBinaryValue());
      assertEquals(Double.valueOf(42.0), readHandler.getAnalogValue());

      // a direct operate reaches the outstation's control handler
      latchOn(channel, association);
      Control control = controlHandler.received.get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);
      assertEquals(ushort(0), control.index);
      assertEquals(OpType.LATCH_ON, control.value.code.opType);
      assertEquals(OperateType.DIRECT_OPERATE, control.operateType);
      assertEquals(ubyte(1), control.value.count);
      assertEquals(uint(1000), control.value.onTime);
      assertEquals(uint(2000), control.value.offTime);

      // the outstation application doesn't override supportAssignClass, so ASSIGN_CLASS is refused
      Request assignClass = new Request();
      assignClass.addAllObjects(Variation.GROUP60_VAR2);
      assignClass.addAllObjects(Variation.GROUP1_VAR0);
      ExecutionException refused =
          assertThrows(
              ExecutionException.class,
              () ->
                  channel
                      .sendAndExpectEmptyResponse(
                          association, FunctionCode.ASSIGN_CLASS, assignClass)
                      .toCompletableFuture()
                      .get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS));
      assertEquals(
          EmptyResponseError.IIN_ERROR, ((EmptyResponseException) refused.getCause()).error);

      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a channel that serves only its first outstation, one that answers an outstation from
  // another's database, and one that calls the first outstation's callbacks for the second
  @Test
  @Timeout(60)
  void masterReachesEachOutstationOfAChannel() throws Exception {
    Runtime runtime = new Runtime(new RuntimeConfig().withNumCoreThreads(ushort(2)));
    try {
      UShort secondAddress = ushort(1025);
      TestControlHandler firstControls = new TestControlHandler();
      TestControlHandler secondControls = new TestControlHandler();
      OutstationBuilder builder = new OutstationBuilder();
      addOutstation(builder, OUTSTATION_ADDRESS, firstControls, true, 42.0);
      addOutstation(builder, secondAddress, secondControls, false, 7.0);
      OutstationServer server =
          OutstationServer.create(runtime, new TcpServer(MULTI_DROP_ENDPOINT), LinkErrorMode.CLOSE);
      OutstationChannel outstationChannel =
          server.addChannel(builder, AddressFilter.any(), state -> {});
      server.bind();
      outstationChannel.enable();

      CompletableFuture<Void> connected = new CompletableFuture<>();
      TcpClient client = new TcpClient(new EndpointList(MULTI_DROP_ENDPOINT));
      client.setListener(
          state -> {
            if (state == ClientState.CONNECTED) {
              connected.complete(null);
            }
          });
      MasterChannel channel =
          MasterChannel.startTcpClient(runtime, new MasterChannelConfig(MASTER_ADDRESS), client);
      TestReadHandler firstReads = new TestReadHandler();
      TestReadHandler secondReads = new TestReadHandler();
      AssociationId first =
          channel.addAssociation(
              OUTSTATION_ADDRESS,
              quietAssociation(),
              firstReads,
              UtcTimestamp::invalid,
              new TestAssociationInformation());
      AssociationId second =
          channel.addAssociation(
              secondAddress,
              quietAssociation(),
              secondReads,
              UtcTimestamp::invalid,
              new TestAssociationInformation());
      channel.enable();
      connected.get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);

      readClass0(channel, first);
      readClass0(channel, second);
      assertEquals(Boolean.TRUE, firstReads.getBinaryValue());
      assertEquals(Double.valueOf(42.0), firstReads.getAnalogValue());
      assertEquals(Boolean.FALSE, secondReads.getBinaryValue());
      assertEquals(Double.valueOf(7.0), secondReads.getAnalogValue());

      latchOn(channel, second);
      assertEquals(
          ushort(0), secondControls.received.get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS).index);
      assertEquals(false, firstControls.received.isDone());

      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // add an outstation at `address` whose binary and analog inputs 0 have the values given
  static Outstation addOutstation(
      OutstationBuilder builder,
      UShort address,
      ControlHandler controlHandler,
      boolean binary,
      double analog) {
    Outstation outstation =
        builder.addOutstation(
            new OutstationConfig(address, MASTER_ADDRESS),
            new DatabaseConfig(EventBufferConfig.noEvents()),
            new TestOutstationApplication(),
            new TestOutstationInformation(),
            controlHandler);
    outstation.transaction(
        db -> {
          Flags online = new Flags(Flag.ONLINE);
          db.addBinaryInput(ushort(0), EventClass.NONE, new BinaryInputConfig());
          db.addAnalogInput(ushort(0), EventClass.NONE, new AnalogInputConfig());
          db.updateBinaryInput(
              new BinaryInput(ushort(0), binary, online, Timestamp.invalidTimestamp()),
              UpdateOptions.detectEvent());
          db.updateAnalogInput(
              new AnalogInput(ushort(0), analog, online, Timestamp.invalidTimestamp()),
              UpdateOptions.detectEvent());
        });
    return outstation;
  }

  static void readClass0(MasterChannel channel, AssociationId association) throws Exception {
    ReadRequest request = new ReadRequest();
    request.addClasses(true, false, false, false);
    channel
        .read(association, request)
        .toCompletableFuture()
        .get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);
  }

  // a direct operate of a latch on at index 0
  static void latchOn(MasterChannel channel, AssociationId association) throws Exception {
    CommandSet commands = new CommandSet();
    commands.addG12V1U16(
        ushort(0),
        new Group12Var1(
            new ControlCode(TripCloseCode.NUL, false, OpType.LATCH_ON),
            ubyte(1),
            uint(1000),
            uint(2000)));
    channel
        .operate(association, CommandMode.DIRECT_OPERATE, commands)
        .toCompletableFuture()
        .get(WAIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);
  }
}
