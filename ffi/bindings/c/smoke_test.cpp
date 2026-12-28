// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// Smoke test of the C++ bindings: an outstation and a master in one process, talking over TCP
// loopback. It checks that the library loads and that calls, callbacks and async completions
// cross the boundary: a class 0 read returns the outstation's values, and a direct operate
// reaches the outstation's control handler.

#include "dnp3.hpp"

#include <chrono>
#include <condition_variable>
#include <exception>
#include <iostream>
#include <mutex>
#include <stdexcept>
#include <string>

namespace {

const char *const host = "127.0.0.1";
const uint16_t port = 20102;
const uint16_t outstation_address = 1024;
const uint16_t master_address = 1;
const auto wait_timeout = std::chrono::seconds(10);

enum class Result { pending, success, failure };

// written by callbacks on the runtime's threads, read by the test thread
struct State {
    std::mutex mutex;
    std::condition_variable changed;

    bool connected = false;
    bool binary_received = false;
    bool binary_value = false;
    bool analog_received = false;
    double analog_value = 0.0;
    Result read_result = Result::pending;
    Result command_result = Result::pending;
    dnp3::CommandError command_error = dnp3::CommandError::ok;
    bool control_received = false;
    uint16_t control_index = 0;
    dnp3::OpType control_op_type = dnp3::OpType::nul;
    uint8_t control_count = 0;
    uint32_t control_on_time = 0;
    uint32_t control_off_time = 0;
    dnp3::OperateType operate_type = dnp3::OperateType::select_before_operate;

    template <class F> void update(F f)
    {
        {
            std::lock_guard<std::mutex> lock(mutex);
            f();
        }
        changed.notify_all();
    }

    template <class P> void wait_for(P predicate, const std::string &what)
    {
        std::unique_lock<std::mutex> lock(mutex);
        if (!changed.wait_for(lock, wait_timeout, predicate)) {
            throw std::runtime_error("timed out waiting for " + what);
        }
    }
};

void check(bool condition, const std::string &what)
{
    if (!condition) {
        throw std::runtime_error("check failed: " + what);
    }
}

// ---- outstation ----

// keeps every default but the CROB operate, and two selects that throw
class OutstationApplication : public dnp3::OutstationApplication {
public:
    explicit OutstationApplication(State &state) : state(state) {}

private:
    State &state;

    dnp3::CommandStatus operate_g12v1(const dnp3::Group12Var1 &control, uint16_t index, dnp3::OperateType op_type,
                                      dnp3::DatabaseHandle &database) override
    {
        state.update([&]() {
            state.control_received = true;
            state.control_index = index;
            state.control_op_type = control.code.op_type;
            state.control_count = control.count;
            state.control_on_time = control.on_time;
            state.control_off_time = control.off_time;
            state.operate_type = op_type;
        });
        return dnp3::CommandStatus::success;
    }

    // one throws an exception, the other a value of another type, which the bindings catch apart
    dnp3::CommandStatus select_g12v1(const dnp3::Group12Var1 &control, uint16_t index, dnp3::DatabaseHandle &database) override
    {
        throw std::runtime_error("the select fails");
    }
    dnp3::CommandStatus select_g41v2(int16_t value, uint16_t index, dnp3::DatabaseHandle &database) override { throw 42; }
};

// ---- master ----

class ReadHandler : public dnp3::ReadHandler {
public:
    explicit ReadHandler(State &state) : state(state) {}

private:
    State &state;

    void handle_binary_input(const dnp3::HeaderInfo &info, dnp3::BinaryInputIterator &it) override
    {
        while (it.next()) {
            const auto value = it.get();
            if (value.index == 0) {
                state.update([&]() {
                    state.binary_received = true;
                    state.binary_value = value.value;
                });
            }
        }
    }

    void handle_analog_input(const dnp3::HeaderInfo &info, dnp3::AnalogInputIterator &it) override
    {
        while (it.next()) {
            const auto value = it.get();
            if (value.index == 0) {
                state.update([&]() {
                    state.analog_received = true;
                    state.analog_value = value.value;
                });
            }
        }
    }
};

class MasterApplication : public dnp3::MasterApplication {
    dnp3::UtcTimestamp get_current_time() override { return dnp3::UtcTimestamp::invalid(); }
};

class ReadTaskCallback : public dnp3::ReadTaskCallback {
public:
    explicit ReadTaskCallback(State &state) : state(state) {}

private:
    State &state;

    void on_complete(dnp3::Nothing result) override
    {
        state.update([&]() { state.read_result = Result::success; });
    }

    void on_failure(dnp3::ReadError error) override
    {
        std::cerr << "read failed: " << dnp3::to_string(error) << std::endl;
        state.update([&]() { state.read_result = Result::failure; });
    }
};

class CommandTaskCallback : public dnp3::CommandTaskCallback {
public:
    explicit CommandTaskCallback(State &state) : state(state) {}

private:
    State &state;

    void on_complete(dnp3::Nothing result) override
    {
        state.update([&]() { state.command_result = Result::success; });
    }

    void on_failure(dnp3::CommandError error) override
    {
        state.update([&]() {
            state.command_result = Result::failure;
            state.command_error = error;
        });
    }
};

// ---- test ----

void run(State &state)
{
    // declared first so it's destroyed last, after the outstation and master
    dnp3::RuntimeConfig runtime_config;
    runtime_config.num_core_threads = 2;
    dnp3::Runtime runtime(runtime_config);

    dnp3::TcpServerConfig tcp{host, port};
    dnp3::OutstationServerBuilder server_builder(tcp, dnp3::LinkErrorMode::close);
    dnp3::OutstationConfig outstation_config(outstation_address, master_address);
    dnp3::DatabaseConfig database_config(dnp3::EventBufferConfig::no_events());
    dnp3::OutstationChannelBuilder builder;
    builder.set_write_timeout(std::chrono::seconds(10));
    auto add_points = dnp3::functional::database_transaction([](dnp3::Database &db) {
        const dnp3::Flags online(dnp3::flag::online);
        db.add_binary_input(0, dnp3::EventClass::none, dnp3::BinaryInputConfig());
        db.add_analog_input(0, dnp3::EventClass::none, dnp3::AnalogInputConfig());
        db.update_binary_input(dnp3::BinaryInput(0, true, online, dnp3::Timestamp::invalid_timestamp()), dnp3::UpdateOptions::detect_event());
        db.update_analog_input(dnp3::AnalogInput(0, 42.0, online, dnp3::Timestamp::invalid_timestamp()), dnp3::UpdateOptions::detect_event());
    });
    auto outstation = builder.add_outstation(outstation_config, database_config, std::make_unique<OutstationApplication>(state));
    outstation.transaction(add_points);
    auto filter = dnp3::AddressFilter::any();
    auto outstation_channel = server_builder.add_channel(builder, filter, dnp3::functional::connection_state_listener([](dnp3::ConnectionState) {}));
    // adding the channel took the builder: what's left only reports that it was consumed
    try {
        builder.add_outstation(outstation_config, database_config, std::make_unique<OutstationApplication>(state));
        check(false, "an added builder is consumed");
    }
    catch (const dnp3::ParamException &ex) {
        check(ex.error == dnp3::ParamError::consumed, "an added builder is consumed");
    }
    auto server = dnp3::OutstationServer::start_tcp(runtime, server_builder);
    // a channel starts disabled
    outstation_channel.enable();

    dnp3::EndpointList endpoints{host, port};
    dnp3::TcpClientConfig client(endpoints);
    dnp3::MasterChannelConfig channel_config(master_address);
    channel_config.set_write_timeout(std::chrono::seconds(10));
    auto channel = dnp3::MasterChannel::create_tcp_client(
        runtime, client, channel_config, dnp3::functional::client_state_listener([&state](dnp3::ClientState client_state) {
            state.update([&]() { state.connected = client_state == dnp3::ClientState::connected; });
        }));
    // no startup integrity poll or unsolicited setup, so only the test's own requests are made
    dnp3::AssociationConfig config;
    config.set_disable_unsol_classes(dnp3::EventClasses::none());
    config.set_enable_unsol_classes(dnp3::EventClasses::none());
    config.set_startup_integrity_classes(dnp3::Classes::none());
    auto association = channel.add_association(outstation_address, config, std::make_unique<ReadHandler>(state),
                                               std::make_unique<MasterApplication>());
    channel.enable();
    state.wait_for([&]() { return state.connected; }, "the master to connect");

    // a class 0 read returns the outstation's values
    dnp3::ReadRequest request;
    request.add_classes(true, false, false, false);
    channel.read(association, request, std::make_unique<ReadTaskCallback>(state));
    state.wait_for([&]() { return state.read_result != Result::pending; }, "the read");
    {
        std::lock_guard<std::mutex> lock(state.mutex);
        check(state.read_result == Result::success, "the read succeeds");
        check(state.binary_received && state.binary_value, "binary input 0 is read as true");
        check(state.analog_received && state.analog_value == 42.0, "analog input 0 is read as 42.0");
    }

    const auto operate = [&](dnp3::CommandMode mode, dnp3::CommandSet &commands) {
        state.update([&]() { state.command_result = Result::pending; });
        channel.operate(association, mode, commands, std::make_unique<CommandTaskCallback>(state));
        state.wait_for([&]() { return state.command_result != Result::pending; }, "the operate");
    };
    const auto check_bad_status = [&](const std::string &what) {
        std::lock_guard<std::mutex> lock(state.mutex);
        check(state.command_result == Result::failure, what);
        check(state.command_error == dnp3::CommandError::bad_status, what + " with bad_status, not " + dnp3::to_string(state.command_error));
    };

    // a select that throws answers a failure without IIN2.2 (HARDWARE_ERROR), and the operate below
    // shows that the session goes on: catches a throw that ends the process, or that answers SUCCESS or
    // the default of NOT_SUPPORTED, which the master reports as an IIN error
    dnp3::CommandSet throws_exception;
    throws_exception.add_g12_v1_u16(0, dnp3::Group12Var1(dnp3::ControlCode(dnp3::TripCloseCode::nul, false, dnp3::OpType::latch_on), 1, 1000, 2000));
    operate(dnp3::CommandMode::select_before_operate, throws_exception);
    check_bad_status("a select that throws an exception fails");
    dnp3::CommandSet throws_int;
    throws_int.add_g41_v2_u16(0, 5);
    operate(dnp3::CommandMode::select_before_operate, throws_int);
    check_bad_status("a select that throws an int fails");

    // a direct operate reaches the outstation's control handler
    dnp3::CommandSet commands;
    commands.add_g12_v1_u16(0, dnp3::Group12Var1(dnp3::ControlCode(dnp3::TripCloseCode::nul, false, dnp3::OpType::latch_on), 1, 1000, 2000));
    operate(dnp3::CommandMode::direct_operate, commands);
    {
        std::lock_guard<std::mutex> lock(state.mutex);
        check(state.command_result == Result::success, std::string("the operate succeeds, not: ") + dnp3::to_string(state.command_error));
        check(state.control_received, "the outstation receives the control");
        check(state.control_index == 0, "the control is for index 0");
        check(state.control_op_type == dnp3::OpType::latch_on, "the control is latch on");
        check(state.control_count == 1 && state.control_on_time == 1000 && state.control_off_time == 2000,
              "the control has count 1, on time 1000 and off time 2000");
        check(state.operate_type == dnp3::OperateType::direct_operate, "the control is a direct operate");
    }
}

} // namespace

int main()
{
    State state;
    try {
        run(state);
    }
    catch (const std::exception &ex) {
        std::cerr << ex.what() << std::endl;
        std::cout << "smoke test failed" << std::endl;
        return 1;
    }
    std::cout << "smoke test passed" << std::endl;
    return 0;
}
