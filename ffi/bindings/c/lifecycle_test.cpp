// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// Lifetime of a master channel that a ConnectionHandler receives, through the C++ bindings: the
// channel passed to `start` is move-constructed into an owner of the application's and then used
// from another thread. Then the library destroys the callbacks once both channels stop. Each wait is bounded.

#include "dnp3.hpp"

#include <chrono>
#include <condition_variable>
#include <exception>
#include <iostream>
#include <memory>
#include <mutex>
#include <string>
#include <thread>

namespace {

const char *const host = "127.0.0.1";
const uint16_t port = 20144;
const uint16_t outstation_address = 1024;
const uint16_t master_address = 1;
const auto wait_timeout = std::chrono::seconds(10);

// written by callbacks on the runtime's threads, read by the test thread
struct State {
    std::mutex mutex;
    std::condition_variable changed;

    std::unique_ptr<dnp3::MasterChannel> channel;
    bool read_done = false;
    bool read_succeeded = false;
    bool binary_value = false;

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

class ConnectionHandler : public dnp3::ConnectionHandler {
public:
    explicit ConnectionHandler(State &state) : state(state) {}

private:
    State &state;

    void accept(const char *remote_addr, dnp3::AcceptHandler &acceptor) override
    {
        dnp3::MasterChannelConfig config(master_address);
        acceptor.accept(dnp3::LinkErrorMode::close, config);
    }

    void start(const char *remote_addr, dnp3::MasterChannel &channel) override
    {
        // the reference belongs to the library, so the channel moves into an owner of ours
        auto owned = std::make_unique<dnp3::MasterChannel>(std::move(channel));
        state.update([&]() {
            if (!state.channel) {
                state.channel = std::move(owned);
            }
        });
    }

    void accept_with_link_id(const char *remote_addr, uint16_t source, uint16_t destination, dnp3::IdentifiedLinkHandler &acceptor) override {}
    void start_with_link_id(const char *remote_addr, uint16_t source, uint16_t destination, dnp3::MasterChannel &channel) override {}
};

// the callbacks each hold a token, which shows when the library has destroyed them all
using Token = std::shared_ptr<int>;

class ReadHandler : public dnp3::ReadHandler {
public:
    ReadHandler(State &state, Token token) : state(state), token(std::move(token)) {}

private:
    State &state;
    Token token;

    void handle_binary_input(const dnp3::HeaderInfo &info, dnp3::BinaryInputIterator &it) override
    {
        while (it.next()) {
            const auto value = it.get();
            if (value.index == 0) {
                state.update([&]() { state.binary_value = value.value; });
            }
        }
    }
};

class OutstationApplication : public dnp3::OutstationApplication {
public:
    explicit OutstationApplication(Token token) : token(std::move(token)) {}

private:
    Token token;
};

class MasterApplication : public dnp3::MasterApplication {
public:
    explicit MasterApplication(Token token) : token(std::move(token)) {}

private:
    Token token;

    dnp3::UtcTimestamp get_current_time() override { return dnp3::UtcTimestamp::invalid(); }
};

class ReadTaskCallback : public dnp3::ReadTaskCallback {
public:
    explicit ReadTaskCallback(State &state) : state(state) {}

private:
    State &state;

    void on_complete(dnp3::Nothing result) override
    {
        state.update([&]() {
            state.read_done = true;
            state.read_succeeded = true;
        });
    }

    void on_failure(dnp3::ReadError error) override
    {
        std::cerr << "read failed: " << dnp3::to_string(error) << std::endl;
        state.update([&]() { state.read_done = true; });
    }
};

// catches a bridge or server that still owns, stops or frees the channel once `start` returns, and
// callbacks that are never destroyed once their channels stop
void run(State &state)
{
    // declared first so it's destroyed last
    dnp3::RuntimeConfig runtime_config;
    runtime_config.num_core_threads = 2;
    dnp3::Runtime runtime(runtime_config);

    dnp3::TcpServerConfig tcp{host, port};
    dnp3::LinkIdConfig link_id_config;
    auto server = dnp3::MasterServer::start_tcp(runtime, tcp, link_id_config, std::make_unique<ConnectionHandler>(state));

    dnp3::EndpointList endpoints{host, port};
    dnp3::TcpClientConfig client(endpoints);
    dnp3::OutstationConfig outstation_config(outstation_address, master_address);
    dnp3::DatabaseConfig database_config(dnp3::EventBufferConfig::no_events());
    dnp3::OutstationChannelBuilder builder;
    auto token = std::make_shared<int>(0);
    const std::weak_ptr<int> callbacks = token;
    auto outstation = builder.add_outstation(outstation_config, database_config, std::make_unique<OutstationApplication>(token));
    auto add_points = dnp3::functional::database_transaction([](dnp3::Database &db) {
        db.add_binary_input(0, dnp3::EventClass::none, dnp3::BinaryInputConfig());
        db.update_binary_input(dnp3::BinaryInput(0, true, dnp3::Flags(dnp3::flag::online), dnp3::Timestamp::invalid_timestamp()),
                               dnp3::UpdateOptions::detect_event());
    });
    outstation.transaction(add_points);
    auto outstation_channel = dnp3::OutstationChannel::create_tcp_client(
        runtime, client, builder, dnp3::functional::client_state_listener([](dnp3::ClientState) {}));
    outstation_channel.enable();

    state.wait_for([&]() { return state.channel != nullptr; }, "the server to start a channel");

    // the channel is used from a thread other than the callback's
    std::exception_ptr error;
    std::thread user([&]() {
        try {
            auto &channel = *state.channel;
            dnp3::AssociationConfig config;
            config.set_disable_unsol_classes(dnp3::EventClasses::none());
            config.set_enable_unsol_classes(dnp3::EventClasses::none());
            config.set_startup_integrity_classes(dnp3::Classes::none());
            auto association = channel.add_association(outstation_address, config, std::make_unique<ReadHandler>(state, token),
                                                       std::make_unique<MasterApplication>(token));
            channel.enable();
            dnp3::ReadRequest request;
            request.add_classes(true, false, false, false);
            channel.read(association, request, std::make_unique<ReadTaskCallback>(state));
        }
        catch (...) {
            error = std::current_exception();
        }
    });
    user.join();
    if (error) {
        std::rethrow_exception(error);
    }

    state.wait_for([&]() { return state.read_done; }, "the read");
    {
        std::lock_guard<std::mutex> lock(state.mutex);
        check(state.read_succeeded && state.binary_value, "the outstation answers the read on the moved channel");
    }

    // both channels and the outstation are still held here, so only the end of their tasks destroys
    // the callbacks
    token.reset();
    check(!callbacks.expired(), "running channels hold their callbacks");
    state.channel->shutdown();
    outstation_channel.shutdown();
    const auto deadline = std::chrono::steady_clock::now() + wait_timeout;
    while (!callbacks.expired()) {
        check(std::chrono::steady_clock::now() < deadline, "stopped channels release their callbacks");
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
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
        std::cout << "lifecycle test failed" << std::endl;
        return 1;
    }
    std::cout << "lifecycle test passed" << std::endl;
    return 0;
}
