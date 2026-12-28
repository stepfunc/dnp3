// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

package io.stepfunc.dnp3.tests;

import static org.joou.Unsigned.*;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import io.stepfunc.dnp3.*;
import io.stepfunc.dnp3.Runtime;
import java.lang.ref.WeakReference;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.time.Duration;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.joou.UByte;
import org.joou.UShort;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.function.Executable;

// Lifetime and shutdown behavior of the handle classes, through the Java bindings. Each wait is
// bounded, so a call that never returns fails its test instead of hanging the run.
class LifecycleTest {
  static final UShort OUTSTATION_ADDRESS = ushort(1024);
  static final UShort MASTER_ADDRESS = ushort(1);
  static final long WAIT_SECONDS = 10;
  static final String CERTS = "../../../../certs/self_signed/";
  // nothing listens here, so a channel to it stays disconnected
  static final UShort UNUSED_PORT = ushort(20119);
  static final String HOST = "127.0.0.1";

  static Runtime runtime(int threads) {
    return new Runtime(new RuntimeConfig().withNumCoreThreads(ushort(threads)));
  }

  // a channel of one outstation, and the outstation
  static class Station {
    final OutstationChannel channel;
    final Outstation outstation;

    Station(OutstationChannel channel, Outstation outstation) {
      this.channel = channel;
      this.outstation = outstation;
    }
  }

  // add an outstation that calls `application` to `builder`
  static Outstation addOutstation(
      OutstationChannelBuilder builder,
      OutstationConfig config,
      OutstationApplication application) {
    return builder.addOutstation(
        config, new DatabaseConfig(EventBufferConfig.noEvents()), application);
  }

  // a channel of one outstation, added to `serverBuilder` and enabled: one starts disabled
  static Station addChannel(
      OutstationServerBuilder serverBuilder, UShort address, AddressFilter filter) {
    return addChannel(
        serverBuilder,
        new OutstationConfig(address, MASTER_ADDRESS),
        new SmokeTest.TestOutstationApplication(),
        filter);
  }

  static Station addChannel(
      OutstationServerBuilder serverBuilder,
      OutstationConfig config,
      OutstationApplication application,
      AddressFilter filter) {
    OutstationChannelBuilder builder = new OutstationChannelBuilder();
    Outstation outstation = addOutstation(builder, config, application);
    OutstationChannel channel = serverBuilder.addChannel(builder, filter, state -> {});
    channel.enable();
    return new Station(channel, outstation);
  }

  // a builder of a server on a port the OS assigns
  static OutstationServerBuilder serverBuilder() {
    return new OutstationServerBuilder(new TcpServerConfig(HOST, ushort(0)), LinkErrorMode.CLOSE);
  }

  // a running server, and its one channel
  static class StationServer {
    final OutstationServer server;
    final Station station;

    StationServer(OutstationServer server, Station station) {
      this.server = server;
      this.station = station;
    }
  }

  static StationServer startServer(Runtime runtime) {
    OutstationServerBuilder serverBuilder = serverBuilder();
    Station station = addChannel(serverBuilder, OUTSTATION_ADDRESS, AddressFilter.any());
    return new StationServer(OutstationServer.startTcp(runtime, serverBuilder), station);
  }

  // the same server with TLS
  static OutstationServer startTlsServer(Runtime runtime, TlsServerConfig tls) {
    OutstationServerBuilder serverBuilder = serverBuilder();
    addChannel(serverBuilder, OUTSTATION_ADDRESS, AddressFilter.any());
    return OutstationServer.startTls(runtime, serverBuilder, tls);
  }

  static void addBinaryInput(Outstation outstation) {
    outstation.transaction(
        db -> {
          db.addBinaryInput(ushort(0), EventClass.NONE, new BinaryInputConfig());
          db.updateBinaryInput(
              new BinaryInput(
                  ushort(0), true, new Flags(Flag.ONLINE), Timestamp.invalidTimestamp()),
              UpdateOptions.detectEvent());
        });
  }

  static AssociationConfig associationConfig() {
    // no startup integrity poll or unsolicited setup, so only the test's own requests are made
    return SmokeTest.quietAssociation();
  }

  static class Connected implements ClientStateListener {
    final CompletableFuture<Void> connected = new CompletableFuture<>();

    @Override
    public void onChange(ClientState state) {
      if (state == ClientState.CONNECTED) {
        connected.complete(null);
      }
    }

    void await() throws Exception {
      connected.get(WAIT_SECONDS, TimeUnit.SECONDS);
    }
  }

  static MasterChannel channel(Runtime runtime, UShort port, ClientStateListener listener) {
    return channel(runtime, port, listener, new MasterChannelConfig(MASTER_ADDRESS));
  }

  static MasterChannel channel(
      Runtime runtime, UShort port, ClientStateListener listener, MasterChannelConfig config) {
    TcpClientConfig client = new TcpClientConfig(new EndpointList(HOST, port));
    return MasterChannel.createTcpClient(runtime, client, config, listener);
  }

  static AssociationId addAssociation(MasterChannel channel, UShort address, ReadHandler handler) {
    return channel.addAssociation(address, associationConfig(), handler, UtcTimestamp::invalid);
  }

  static ReadRequest class0() {
    ReadRequest request = new ReadRequest();
    request.addClasses(true, false, false, false);
    return request;
  }

  static void assertParamError(ParamError expected, Executable call) {
    assertEquals(expected, assertThrows(ParamException.class, call).error);
  }

  // retries until `port` can be bound, which needs every listener on it to be closed
  static void awaitPortReleased(int port) throws Exception {
    long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS);
    while (true) {
      try (ServerSocket socket = new ServerSocket()) {
        socket.bind(new InetSocketAddress("127.0.0.1", port));
        return;
      } catch (java.io.IOException e) {
        if (System.nanoTime() > deadline) {
          fail("port " + port + " is still bound");
        }
        Thread.sleep(50);
      }
    }
  }

  static class FileReaderRecorder implements FileReader {
    final AtomicInteger aborts = new AtomicInteger();

    @Override
    public boolean opened(org.joou.UInteger size) {
      return true;
    }

    @Override
    public boolean blockReceived(org.joou.UInteger blockNum, List<UByte> data) {
      return true;
    }

    @Override
    public void aborted(FileError error) {
      aborts.incrementAndGet();
    }

    @Override
    public void completed() {}
  }

  // catches a shutdown() that isn't wired to the channel, and a request queued after the
  // shutdown instead of being refused
  @Test
  @Timeout(60)
  void shutDownChannelFailsLaterCalls() throws Exception {
    Runtime runtime = runtime(2);
    try {
      MasterChannel channel = channel(runtime, UNUSED_PORT, state -> {});
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, new ReadHandler() {});
      PollId poll = channel.addPoll(association, class0(), Duration.ofSeconds(60));
      channel.enable();
      channel.disable();

      channel.shutdown();
      channel.shutdown();

      // these never fail: after a shutdown they do nothing
      channel.enable();
      channel.disable();
      channel.setDecodeLevel(DecodeLevel.nothing());
      assertParamError(ParamError.SHUTDOWN, () -> channel.removePoll(poll));
      assertParamError(ParamError.SHUTDOWN, () -> channel.read(association, class0()));
    } finally {
      runtime.shutdown();
    }
  }

  // catches a blocking call that is refused at entry with RUNTIME_DESTROYED instead of behaving
  // as shut down, a request queued on a closed queue instead of refused, a refused file read
  // that still reports an abort, and a blocking call whose
  // future uses a Tokio timer (it panics after the teardown, which aborts the process)
  @Test
  @Timeout(60)
  void objectsBehaveAsShutDownAfterRuntimeShutdown() throws Exception {
    Runtime runtime = runtime(2);
    MasterChannel channel = channel(runtime, UNUSED_PORT, state -> {});
    AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, new ReadHandler() {});
    PollId poll = channel.addPoll(association, class0(), Duration.ofSeconds(60));
    MasterChannel udpChannel =
        MasterChannel.createUdp(
            runtime, new MasterUdpConfig(HOST, ushort(0)), new MasterChannelConfig(MASTER_ADDRESS));
    StationServer running = startServer(runtime);
    OutstationServer server = running.server;
    Station station = running.station;

    runtime.shutdown();

    // these need no runtime, and do nothing now
    channel.enable();
    channel.disable();
    channel.setDecodeLevel(DecodeLevel.nothing());
    // every blocking method of the master channel
    assertParamError(
        ParamError.SHUTDOWN, () -> addAssociation(channel, ushort(1025), new ReadHandler() {}));
    assertParamError(
        ParamError.SHUTDOWN,
        () ->
            udpChannel.addUdpAssociation(
                OUTSTATION_ADDRESS,
                HOST,
                ushort(20113),
                associationConfig(),
                new ReadHandler() {},
                UtcTimestamp::invalid));
    assertParamError(ParamError.SHUTDOWN, () -> channel.removeAssociation(association));
    assertParamError(
        ParamError.SHUTDOWN, () -> channel.addPoll(association, class0(), Duration.ofSeconds(60)));
    assertParamError(ParamError.SHUTDOWN, () -> channel.removePoll(poll));

    // a refused file read fails synchronously and never reports an abort
    FileReaderRecorder reader = new FileReaderRecorder();
    assertParamError(
        ParamError.SHUTDOWN,
        () -> channel.readFile(association, "file.txt", FileReadConfig.defaults(), reader));
    assertEquals(0, reader.aborts.get());

    // async requests and a demanded poll are refused synchronously too
    assertParamError(ParamError.SHUTDOWN, () -> channel.demandPoll(poll));
    assertParamError(ParamError.SHUTDOWN, () -> channel.read(association, class0()));
    assertParamError(ParamError.SHUTDOWN, () -> channel.checkLinkStatus(association));

    // the outstation channel, and its outstation
    station.channel.enable();
    station.channel.disable();
    station.channel.setDecodeLevel(DecodeLevel.nothing());
    addBinaryInput(station.outstation);

    // nothing new can be created
    assertParamError(
        ParamError.RUNTIME_DESTROYED, () -> channel(runtime, UNUSED_PORT, state -> {}));

    // catches a create that leaves its builder usable when it finds the runtime gone
    OutstationChannelBuilder builder = builder();
    TcpClientConfig client = new TcpClientConfig(new EndpointList(HOST, UNUSED_PORT));
    assertParamError(
        ParamError.RUNTIME_DESTROYED,
        () -> OutstationChannel.createTcpClient(runtime, client, builder, state -> {}));
    assertParamError(
        ParamError.CONSUMED,
        () ->
            addOutstation(
                builder,
                new OutstationConfig(ushort(1025), MASTER_ADDRESS),
                new SmokeTest.TestOutstationApplication()));

    // the same for a start of a server
    OutstationServerBuilder unstarted = serverBuilder();
    assertParamError(
        ParamError.RUNTIME_DESTROYED, () -> OutstationServer.startTcp(runtime, unstarted));
    assertParamError(
        ParamError.CONSUMED, () -> addChannel(unstarted, OUTSTATION_ADDRESS, AddressFilter.any()));

    channel.shutdown();
    station.channel.shutdown();
    server.shutdown();
    runtime.setShutdownTimeout(Duration.ofSeconds(1));
    runtime.shutdown();
  }

  // catches a shutdown() that waits for calls already in progress, which here would wait for a
  // read handler that is only released after shutdown() returns
  @Test
  @Timeout(60)
  void shutdownOverlapsACallInProgress() throws Exception {
    Runtime runtime = runtime(2);
    try {
      StationServer running = startServer(runtime);
      OutstationServer server = running.server;
      addBinaryInput(running.station.outstation);

      CountDownLatch entered = new CountDownLatch(1);
      CountDownLatch release = new CountDownLatch(1);
      // whether the handler was released rather than giving up; bounded so a broken shutdown
      // can't hang the run
      CompletableFuture<Boolean> released = new CompletableFuture<>();
      ReadHandler blocking =
          new ReadHandler() {
            @Override
            public void handleBinaryInput(HeaderInfo info, List<BinaryInput> values) {
              entered.countDown();
              try {
                released.complete(release.await(WAIT_SECONDS, TimeUnit.SECONDS));
              } catch (InterruptedException e) {
                released.complete(false);
                Thread.currentThread().interrupt();
              }
            }
          };
      Connected listener = new Connected();
      MasterChannel channel = channel(runtime, server.getLocalPort(), listener);
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, blocking);
      channel.enable();
      listener.await();

      // the master's task is held in the read handler
      channel.read(association, class0());
      assertTrue(entered.await(WAIT_SECONDS, TimeUnit.SECONDS));
      // a call in progress: it waits for the master's task
      CountDownLatch starting = new CountDownLatch(1);
      CompletableFuture<ParamError> inProgress =
          CompletableFuture.supplyAsync(
              () -> {
                try {
                  starting.countDown();
                  channel.addPoll(association, class0(), Duration.ofSeconds(60));
                  return null;
                } catch (ParamException e) {
                  return e.error;
                }
              });

      assertTrue(starting.await(WAIT_SECONDS, TimeUnit.SECONDS));
      // the call publishes its request on its own thread, without a worker, so by now it's queued
      // behind the read that the handler is holding
      Thread.sleep(200);

      channel.shutdown();
      assertParamError(ParamError.SHUTDOWN, () -> channel.removeAssociation(association));
      channel.shutdown();

      release.countDown();
      assertEquals(ParamError.SHUTDOWN, inProgress.get(WAIT_SECONDS, TimeUnit.SECONDS));
      // a shutdown that waited for the call could only return once the handler gave up
      assertTrue(released.get(WAIT_SECONDS, TimeUnit.SECONDS));
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // what a program holds of a connected master and outstation, and the callbacks it gave them:
  // only native code holds those
  static class Connection {
    final MasterChannel master;
    final OutstationServer server;
    final Station station;
    final List<WeakReference<Object>> callbacks;

    Connection(Runtime runtime) throws Exception {
      OutstationApplication application = new SmokeTest.TestOutstationApplication();
      ReadHandler readHandler = new SmokeTest.TestReadHandler();
      // not a method reference, which could be one object for the whole run
      MasterApplication masterApplication = new InvalidTime();
      Connected listener = new Connected();

      OutstationServerBuilder serverBuilder = serverBuilder();
      station =
          addChannel(
              serverBuilder,
              new OutstationConfig(OUTSTATION_ADDRESS, MASTER_ADDRESS),
              application,
              AddressFilter.any());
      server = OutstationServer.startTcp(runtime, serverBuilder);
      master = channel(runtime, server.getLocalPort(), listener);
      master.addAssociation(
          OUTSTATION_ADDRESS, associationConfig(), readHandler, masterApplication);
      master.enable();
      listener.await();

      callbacks =
          List.of(
              new WeakReference<>(application),
              new WeakReference<>(readHandler),
              new WeakReference<>(masterApplication),
              new WeakReference<>(listener));
    }

    void awaitRelease() throws Exception {
      long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS);
      for (WeakReference<Object> callback : callbacks) {
        while (callback.get() != null) {
          if (System.nanoTime() > deadline) {
            fail("still held: " + callback.get());
          }
          System.gc();
          Thread.sleep(10);
        }
      }
      // these were held all along, and still work
      addBinaryInput(station.outstation);
      station.channel.shutdown();
      master.shutdown();
      server.shutdown();
    }
  }

  static class InvalidTime implements MasterApplication {
    @Override
    public UtcTimestamp getCurrentTime() {
      return UtcTimestamp.invalid();
    }
  }

  // both catch a stopped channel, server or outstation that keeps the callbacks: in an application
  // they may refer to it, and then none would ever be collected
  @Test
  @Timeout(60)
  void channelsReleaseTheirCallbacksAfterTheirShutdown() throws Exception {
    Runtime runtime = runtime(2);
    try {
      Connection connection = new Connection(runtime);
      connection.master.shutdown();
      connection.server.shutdown();
      connection.awaitRelease();
    } finally {
      runtime.shutdown();
    }
  }

  @Test
  @Timeout(60)
  void channelsReleaseTheirCallbacksAfterARuntimeShutdown() throws Exception {
    Runtime runtime = runtime(2);
    try {
      Connection connection = new Connection(runtime);
      runtime.shutdown();
      connection.awaitRelease();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a transaction that is refused once the channel is shut down
  @Test
  @Timeout(60)
  void transactionWorksAfterShutdown() throws Exception {
    Runtime runtime = runtime(2);
    try {
      StationServer running = startServer(runtime);
      OutstationServer server = running.server;
      Station station = running.station;
      station.channel.shutdown();

      addBinaryInput(station.outstation);
      CompletableFuture<Boolean> value = new CompletableFuture<>();
      station.outstation.transaction(db -> value.complete(db.getBinaryInput(ushort(0)).value));
      assertEquals(Boolean.TRUE, value.getNow(null));
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches an OutstationChannel.shutdown() that isn't wired, and one that stops the whole server:
  // the server still accepts a connection, and closes it because its channel is gone
  @Test
  @Timeout(60)
  void shuttingDownAChannelLeavesTheServerRunning() throws Exception {
    Runtime runtime = runtime(2);
    try {
      StationServer running = startServer(runtime);
      OutstationServer server = running.server;
      Station station = running.station;

      station.channel.shutdown();
      InetAddress local = InetAddress.getByName("127.0.0.1");
      try (Socket socket = new Socket(local, server.getLocalPort().intValue())) {
        socket.setSoTimeout((int) TimeUnit.SECONDS.toMillis(WAIT_SECONDS));
        assertEquals(-1, socket.getInputStream().read());
      }
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a server shutdown that keeps its listener open, a wrong port reported for a server
  // bound
  // to port 0, and a port that a shutdown clears
  @Test
  @Timeout(60)
  void outstationServerShutdown() throws Exception {
    Runtime runtime = runtime(2);
    try {
      OutstationServer server = startServer(runtime).server;
      int port = server.getLocalPort().intValue();
      new Socket(InetAddress.getByName("127.0.0.1"), port).close();

      server.shutdown();
      server.shutdown();

      assertEquals(port, server.getLocalPort().intValue());
      awaitPortReleased(port);
    } finally {
      runtime.shutdown();
    }
  }

  // catches an addChannel error path that uses up the server's builder, or leaves the channel's
  // usable
  @Test
  @Timeout(60)
  void failedAddChannelUsesUpOnlyTheChannelsBuilder() throws Exception {
    Runtime runtime = runtime(2);
    try {
      OutstationServerBuilder serverBuilder = serverBuilder();
      addBinaryInput(addChannel(serverBuilder, OUTSTATION_ADDRESS, AddressFilter.any()).outstation);
      OutstationChannelBuilder refused = new OutstationChannelBuilder();
      assertParamError(
          ParamError.ADDRESS_FILTER_CONFLICT,
          () -> serverBuilder.addChannel(refused, AddressFilter.any(), state -> {}));
      assertParamError(
          ParamError.CONSUMED,
          () -> serverBuilder.addChannel(refused, new AddressFilter("127.0.0.2"), state -> {}));
      OutstationServer server = OutstationServer.startTcp(runtime, serverBuilder);

      Connected listener = new Connected();
      MasterChannel channel = channel(runtime, server.getLocalPort(), listener);
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, new ReadHandler() {});
      channel.enable();
      listener.await();
      channel.read(association, class0()).get(WAIT_SECONDS, TimeUnit.SECONDS);

      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a blocking call that lost its check for the runtime's own threads: Tokio panics there,
  // which aborts the process
  @Test
  @Timeout(60)
  void startFromACallbackIsRefused() throws Exception {
    Runtime runtime = runtime(2);
    try {
      OutstationServerBuilder serverBuilder = serverBuilder();
      CompletableFuture<ParamError> result = new CompletableFuture<>();
      // the listener's first call, reporting the initial DISABLED state, needs no enable()
      MasterChannel channel =
          channel(
              runtime,
              UNUSED_PORT,
              state -> {
                try {
                  OutstationServer.startTcp(runtime, serverBuilder);
                  result.complete(null);
                } catch (ParamException e) {
                  result.complete(e.error);
                }
              });

      assertEquals(
          ParamError.RUNTIME_CANNOT_BLOCK_WITHIN_ASYNC, result.get(WAIT_SECONDS, TimeUnit.SECONDS));
      channel.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a MasterServer.shutdown() that leaves the listener open until the object is freed
  @Test
  @Timeout(60)
  void masterServerShutdownClosesTheListener() throws Exception {
    Runtime runtime = runtime(2);
    try {
      MasterServer server =
          MasterServer.startTcp(
              runtime,
              new TcpServerConfig(HOST, ushort(20122)),
              new LinkIdConfig(),
              new ConnectionHandler() {
                @Override
                public void accept(String remoteAddr, AcceptHandler acceptor) {}

                @Override
                public void start(String remoteAddr, MasterChannel channel) {}

                @Override
                public void acceptWithLinkId(
                    String remoteAddr,
                    UShort source,
                    UShort destination,
                    IdentifiedLinkHandler acceptor) {}

                @Override
                public void startWithLinkId(
                    String remoteAddr, UShort source, UShort destination, MasterChannel channel) {}
              });

      assertEquals(20122, server.getLocalPort().intValue());
      server.shutdown();
      server.shutdown();

      assertEquals(20122, server.getLocalPort().intValue());
      awaitPortReleased(20122);
    } finally {
      runtime.shutdown();
    }
  }

  // catches a shutdown() that doesn't stop the channel when called from a callback, such as one
  // that needs to block on the runtime, which a callback can't do
  @Test
  @Timeout(60)
  void shutdownFromInsideACallback() throws Exception {
    Runtime runtime = runtime(2);
    try {
      CompletableFuture<MasterChannel> created = new CompletableFuture<>();
      CompletableFuture<Throwable> result = new CompletableFuture<>();
      MasterChannel channel =
          channel(
              runtime,
              UNUSED_PORT,
              state -> {
                try {
                  created.get(WAIT_SECONDS, TimeUnit.SECONDS).shutdown();
                  result.complete(null);
                } catch (Throwable e) {
                  result.complete(e);
                }
              });
      // the listener's first call, reporting the initial DISABLED state, needs no enable()
      created.complete(channel);

      assertEquals(null, result.get(WAIT_SECONDS, TimeUnit.SECONDS));
      assertParamError(
          ParamError.SHUTDOWN,
          () -> addAssociation(channel, OUTSTATION_ADDRESS, new ReadHandler() {}));
    } finally {
      runtime.shutdown();
    }
  }

  // catches a channel disable() that needs a worker thread, or the channel's task: here
  // the only worker waits for the database lock that the transaction holds, so such a disable()
  // couldn't finish until the transaction ends
  @Test
  @Timeout(60)
  void disableDuringATransactionOnAOneWorkerRuntime() throws Exception {
    Runtime runtime = runtime(1);
    try {
      OutstationServerBuilder serverBuilder = serverBuilder();
      // the outstation's task takes the database lock right after this callback, with nothing
      // awaited in between, so once it runs the only worker is waiting for the lock
      CountDownLatch requestStarted = new CountDownLatch(1);
      // no startup unsolicited response, which could take the lock first, or defer the read
      // without this callback
      OutstationConfig config = new OutstationConfig(OUTSTATION_ADDRESS, MASTER_ADDRESS);
      config.setSupportUnsolicited(false);
      Station station =
          addChannel(
              serverBuilder,
              config,
              new SmokeTest.TestOutstationApplication() {
                @Override
                public void processRequestFromIdle(RequestHeader header) {
                  requestStarted.countDown();
                }
              },
              AddressFilter.any());
      addBinaryInput(station.outstation);
      OutstationServer server = OutstationServer.startTcp(runtime, serverBuilder);

      Connected listener = new Connected();
      MasterChannel channel = channel(runtime, server.getLocalPort(), listener);
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, new ReadHandler() {});
      channel.enable();
      listener.await();

      CompletableFuture<Boolean> returned = new CompletableFuture<>();
      station.outstation.transaction(
          db -> {
            // the read reaches the outstation, whose task then waits for the database lock
            channel.read(association, class0());
            try {
              if (!requestStarted.await(WAIT_SECONDS, TimeUnit.SECONDS)) {
                returned.complete(false);
                return;
              }
              CompletableFuture<Void> disable =
                  CompletableFuture.runAsync(station.channel::disable);
              disable.get(WAIT_SECONDS, TimeUnit.SECONDS);
              returned.complete(true);
            } catch (Exception e) {
              returned.complete(false);
            }
          });
      assertEquals(Boolean.TRUE, returned.getNow(false));

      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches requests buffered outside the channel's queue, as spawned tasks would be: with the
  // master held in a read handler, two more reads fill a queue of two, and the next one must be
  // refused at once instead of returning normally
  @Test
  @Timeout(60)
  void aFullRequestQueueRefusesTheRequest() throws Exception {
    Runtime runtime = runtime(2);
    try {
      StationServer running = startServer(runtime);
      OutstationServer server = running.server;
      addBinaryInput(running.station.outstation);

      CountDownLatch entered = new CountDownLatch(1);
      CountDownLatch release = new CountDownLatch(1);
      ReadHandler blocking =
          new ReadHandler() {
            @Override
            public void handleBinaryInput(HeaderInfo info, List<BinaryInput> values) {
              entered.countDown();
              try {
                release.await(WAIT_SECONDS, TimeUnit.SECONDS);
              } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
              }
            }
          };
      Connected listener = new Connected();
      MasterChannelConfig config = new MasterChannelConfig(MASTER_ADDRESS);
      config.setMaxQueuedRequests(ushort(2));
      MasterChannel channel = channel(runtime, server.getLocalPort(), listener, config);
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, blocking);
      channel.enable();
      listener.await();

      // the master's task is held in the read handler, so it takes nothing from its queue
      CompletableFuture<Nothing> held = channel.read(association, class0());
      assertTrue(entered.await(WAIT_SECONDS, TimeUnit.SECONDS));
      CompletableFuture<Nothing> second = channel.read(association, class0());
      CompletableFuture<Nothing> third = channel.read(association, class0());
      assertParamError(ParamError.TOO_MANY_REQUESTS, () -> channel.read(association, class0()));

      release.countDown();
      held.get(WAIT_SECONDS, TimeUnit.SECONDS);
      second.get(WAIT_SECONDS, TimeUnit.SECONDS);
      third.get(WAIT_SECONDS, TimeUnit.SECONDS);
      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }
  // catches a demandPoll() that waits for the master, which fails in a callback: the poll demanded
  // by the first read runs, and a second demand finds the queue of one full
  @Test
  @Timeout(60)
  void aCallbackCanDemandAPoll() throws Exception {
    Runtime runtime = runtime(2);
    try {
      StationServer running = startServer(runtime);
      OutstationServer server = running.server;
      addBinaryInput(running.station.outstation);

      AtomicReference<Executable> demand = new AtomicReference<>();
      AtomicInteger reads = new AtomicInteger();
      CompletableFuture<Void> demanded = new CompletableFuture<>();
      CountDownLatch polled = new CountDownLatch(1);
      ReadHandler demanding =
          new ReadHandler() {
            @Override
            public void handleBinaryInput(HeaderInfo info, List<BinaryInput> values) {
              if (reads.incrementAndGet() > 1) {
                polled.countDown();
                return;
              }
              try {
                demand.get().execute();
                assertParamError(ParamError.TOO_MANY_REQUESTS, demand.get());
                demanded.complete(null);
              } catch (Throwable e) {
                demanded.completeExceptionally(e);
              }
            }
          };
      MasterChannelConfig config = new MasterChannelConfig(MASTER_ADDRESS);
      config.setMaxQueuedRequests(ushort(1));
      Connected listener = new Connected();
      MasterChannel channel = channel(runtime, server.getLocalPort(), listener, config);
      AssociationId association = addAssociation(channel, OUTSTATION_ADDRESS, demanding);
      PollId poll = channel.addPoll(association, class0(), Duration.ofHours(1));
      demand.set(() -> channel.demandPoll(poll));
      channel.enable();
      listener.await();

      channel.read(association, class0());
      demanded.get(WAIT_SECONDS, TimeUnit.SECONDS);
      assertTrue(polled.await(WAIT_SECONDS, TimeUnit.SECONDS));
      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches an address that is looked up as a name, one whose port is taken from its text, and the
  // refusal of an IPv6 address with a scope, without which a link-local one can't be bound
  @Test
  void anAddressIsAnIpAddressWithoutAPort() {
    UShort port = ushort(20000);
    assertParamError(ParamError.INVALID_IP_ADDRESS, () -> new TcpServerConfig("localhost", port));
    assertParamError(
        ParamError.INVALID_IP_ADDRESS, () -> new TcpServerConfig("127.0.0.1:20000", port));
    new TcpServerConfig("fe80::1%3", port);
  }

  // catches a client that doesn't connect where its handler says, and a ConnectionInfo that takes
  // an
  // empty host, whose failure the handler would hear of only as a name that doesn't resolve
  @Test
  @Timeout(60)
  void aConnectionHandlerPicksTheEndpoint() throws Exception {
    assertParamError(ParamError.INVALID_HOST, () -> new ConnectionInfo("", ushort(20000)));

    Runtime runtime = runtime(2);
    try (ServerSocket server = localServer()) {
      OutstationChannel channel =
          OutstationChannel.createTcpClientWithHandler(
              runtime,
              new TcpHandlerConfig("handler"),
              builder(),
              connectTo(ushort(server.getLocalPort())),
              state -> {});
      channel.enable();
      // times out unless the client connects here
      server.accept().close();
      channel.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a createTls... method that drops its TLS configuration and connects in plaintext
  @Test
  @Timeout(60)
  void theTlsMethodsConnectWithTls() throws Exception {
    TlsClientConfig tls = clientTls();

    Runtime runtime = runtime(2);
    try (ServerSocket server = localServer()) {
      UShort port = ushort(server.getLocalPort());
      TcpClientConfig client = new TcpClientConfig(new EndpointList(HOST, port));

      MasterChannel master =
          MasterChannel.createTlsClient(
              runtime, client, tls, new MasterChannelConfig(MASTER_ADDRESS), state -> {});
      master.enable();
      assertTlsHandshake(server);
      master.shutdown();

      OutstationChannel outstation =
          OutstationChannel.createTlsClient(runtime, client, tls, builder(), state -> {});
      outstation.enable();
      assertTlsHandshake(server);
      outstation.shutdown();

      OutstationChannel withHandler =
          OutstationChannel.createTlsClientWithHandler(
              runtime,
              new TcpHandlerConfig("handler"),
              tls,
              builder(),
              connectTo(port),
              state -> {});
      withHandler.enable();
      assertTlsHandshake(server);
      withHandler.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a startTls that drops its TLS configuration and accepts in plaintext: the master
  // reports
  // CONNECTED only once its handshake succeeds
  @Test
  @Timeout(60)
  void aTlsServerAcceptsWithTls() throws Exception {
    Runtime runtime = runtime(2);
    try {
      OutstationServer server = startTlsServer(runtime, serverTls());

      Connected listener = new Connected();
      MasterChannel channel =
          MasterChannel.createTlsClient(
              runtime,
              new TcpClientConfig(new EndpointList(HOST, server.getLocalPort())),
              clientTls(),
              new MasterChannelConfig(MASTER_ADDRESS),
              listener);
      channel.enable();
      listener.await();

      channel.shutdown();
      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a maximum that stays in the configuration and never reaches the server, which would
  // then take the second handshake too
  @Test
  @Timeout(60)
  void aTlsServerRunsAtMostItsConfiguredHandshakes() throws Exception {
    TlsServerConfig tls = serverTls();
    tls.setMaxHandshakes(ushort(1));

    Runtime runtime = runtime(2);
    try {
      OutstationServer server = startTlsServer(runtime, tls);

      int port = server.getLocalPort().intValue();
      InetAddress localhost = InetAddress.getByName("127.0.0.1");
      try (Socket stalled = new Socket(localhost, port);
          Socket refused = new Socket(localhost, port)) {
        // well within the 5 seconds after which the server closes a stalled handshake
        refused.setSoTimeout(2000);
        assertEquals(-1, refused.getInputStream().read());
      }

      server.shutdown();
    } finally {
      runtime.shutdown();
    }
  }

  // catches a factory that loses the name, which then trusts any name, or one that loses the
  // password of an encrypted key
  @Test
  void theTlsFactoriesTakeTheNameAndThePassword() {
    String cert = CERTS + "entity1_cert.pem";
    assertParamError(
        ParamError.INVALID_SERVER_NAME,
        () -> TlsClientConfig.trustCa("not a name", cert, identity("entity2"), MinTlsVersion.V12));
    assertParamError(
        ParamError.INVALID_SERVER_NAME,
        () -> TlsServerConfig.trustCa("not a name", cert, identity("entity2"), MinTlsVersion.V12));

    String ownCert = CERTS + "entity2_cert.pem";
    String encryptedKey = CERTS + "entity2_key_encrypted.pem";
    TlsIdentityFiles withPassword = new TlsIdentityFiles(ownCert, encryptedKey, "password");
    TlsClientConfig.pinCertificate(cert, withPassword, MinTlsVersion.V12);
    TlsServerConfig.pinCertificate(cert, withPassword, MinTlsVersion.V12);

    TlsIdentityFiles withoutPassword = new TlsIdentityFiles(ownCert, encryptedKey);
    assertParamError(
        ParamError.BAD_TLS_CONFIG,
        () -> TlsClientConfig.pinCertificate(cert, withoutPassword, MinTlsVersion.V12));
    assertParamError(
        ParamError.BAD_TLS_CONFIG,
        () -> TlsServerConfig.pinCertificate(cert, withoutPassword, MinTlsVersion.V12));
  }

  static TlsClientConfig clientTls() {
    return TlsClientConfig.pinCertificate(
        CERTS + "entity2_cert.pem", identity("entity1"), MinTlsVersion.V12);
  }

  static TlsServerConfig serverTls() {
    return TlsServerConfig.pinCertificate(
        CERTS + "entity1_cert.pem", identity("entity2"), MinTlsVersion.V12);
  }

  static TlsIdentityFiles identity(String name) {
    return new TlsIdentityFiles(CERTS + name + "_cert.pem", CERTS + name + "_key.pem");
  }

  // a server whose accept() times out unless a client connects
  static ServerSocket localServer() throws Exception {
    ServerSocket server = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"));
    server.setSoTimeout((int) TimeUnit.SECONDS.toMillis(WAIT_SECONDS));
    return server;
  }

  // the next connection starts with a TLS handshake record
  static void assertTlsHandshake(ServerSocket server) throws Exception {
    try (Socket socket = server.accept()) {
      socket.setSoTimeout((int) TimeUnit.SECONDS.toMillis(WAIT_SECONDS));
      assertEquals(0x16, socket.getInputStream().read());
    }
  }

  // the builder of a channel with one outstation
  static OutstationChannelBuilder builder() {
    OutstationChannelBuilder builder = new OutstationChannelBuilder();
    addOutstation(
        builder,
        new OutstationConfig(OUTSTATION_ADDRESS, MASTER_ADDRESS),
        new SmokeTest.TestOutstationApplication());
    return builder;
  }

  static ClientConnectionHandler connectTo(UShort port) {
    return new ClientConnectionHandler() {
      @Override
      public Duration disconnected(String addr, String hostname) {
        return Duration.ofSeconds(1);
      }

      @Override
      public void connecting(String addr, String hostname) {}

      @Override
      public void connectFailed(String addr, String hostname) {}

      @Override
      public void connected(String addr, String hostname) {}

      @Override
      public void resolutionFailed(String hostname) {}

      @Override
      public void next(NextEndpointAction action) {
        action.connectTo(new ConnectionInfo(HOST, port));
      }
    };
  }
}
