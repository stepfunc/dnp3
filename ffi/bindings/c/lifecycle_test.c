// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// Lifetime and shutdown behavior of the handle objects, through the C bindings. Each wait is
// bounded, so a call that never returns fails the test instead of hanging the run.

#include "dnp3.h"

#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define OUTSTATION_ADDRESS 1024
#define MASTER_ADDRESS 1
#define WAIT_TIMEOUT_MS 10000

// written by callbacks and helper threads, read by the test thread
typedef struct state_t {
    pthread_mutex_t lock;
    bool connected;
    bool disconnected_after_connect;
    bool identified;
    bool binary_value;
    bool read_done;
    bool read_succeeded;
    bool handler_entered;
    bool handler_released;
    bool handler_release_timed_out;
    bool handler_exited;
    bool call_starting;
    bool call_done;
    bool second_read_done;
    bool second_read_shutdown;
    // outcomes of the full-queue test's reads: two queued, then one refused
    int read_completed[3];
    int read_failed[3];
    // how many times an application's callbacks were released
    int releases;
    dnp3_param_error_t call_result;
    dnp3_master_channel_t *channel;
    dnp3_association_id_t association;
} state_t;

static void lock(state_t *state) { pthread_mutex_lock(&state->lock); }
static void unlock(state_t *state) { pthread_mutex_unlock(&state->lock); }

static uint64_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}

static void sleep_ms(unsigned ms)
{
    struct timespec ts = {.tv_sec = ms / 1000, .tv_nsec = (long)(ms % 1000) * 1000000};
    nanosleep(&ts, NULL);
}

// waits until the condition holds, failing after WAIT_TIMEOUT_MS
static bool wait_for(state_t *state, bool (*condition)(const state_t *), const char *what)
{
    uint64_t deadline = now_ms() + WAIT_TIMEOUT_MS;
    for (;;) {
        lock(state);
        bool done = condition(state);
        unlock(state);
        if (done) {
            return true;
        }
        if (now_ms() >= deadline) {
            fprintf(stderr, "timed out waiting for %s\n", what);
            return false;
        }
        sleep_ms(10);
    }
}

static bool is_connected(const state_t *state) { return state->connected; }
static bool is_disconnected_after_connect(const state_t *state) { return state->disconnected_after_connect; }
static bool is_read_done(const state_t *state) { return state->read_done; }
static bool is_handler_entered(const state_t *state) { return state->handler_entered; }
static bool is_call_done(const state_t *state) { return state->call_done; }
static bool is_released(const state_t *state) { return state->handler_released; }
static bool is_call_starting(const state_t *state) { return state->call_starting; }
static bool is_second_read_done(const state_t *state) { return state->second_read_done; }
static bool are_queued_reads_done(const state_t *state)
{
    return state->read_done && state->read_completed[0] + state->read_failed[0] > 0 &&
           state->read_completed[1] + state->read_failed[1] > 0;
}
static bool is_handler_exited(const state_t *state) { return state->handler_exited; }
static bool has_channel(const state_t *state) { return state->channel != NULL; }

// for a wait that leaves a thread or callback still using the stack-allocated state: returning
// would let it write to a dead frame, and running exit handlers while it's inside the library can
// crash or hang
static void fail_now(void)
{
    printf("lifecycle test failed\n");
    fflush(NULL);
    _Exit(1);
}

static bool check(bool condition, const char *what)
{
    if (!condition) {
        fprintf(stderr, "check failed: %s\n", what);
    }
    return condition;
}

static bool check_param(dnp3_param_error_t actual, dnp3_param_error_t expected, const char *what)
{
    if (actual != expected) {
        fprintf(stderr, "%s: expected %s, got %s\n", what, dnp3_param_error_to_string(expected), dnp3_param_error_to_string(actual));
        return false;
    }
    return true;
}

static void init_state(state_t *state)
{
    *state = (state_t){0};
    pthread_mutex_init(&state->lock, NULL);
}

// ---- callbacks ----

static void on_client_state(dnp3_client_state_t client_state, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    if (client_state == DNP3_CLIENT_STATE_CONNECTED) {
        state->connected = true;
    }
    else if (state->connected) {
        state->disconnected_after_connect = true;
    }
    unlock(state);
}

static void accept_any(const char *remote_addr, dnp3_accept_handler_t *acceptor, void *ctx)
{
    dnp3_master_channel_config_t *config = NULL;
    dnp3_master_channel_config_create(MASTER_ADDRESS, &config);
    dnp3_accept_handler_accept(acceptor, DNP3_LINK_ERROR_MODE_CLOSE, config);
    dnp3_master_channel_config_destroy(config);
}

// keeps the first channel the server starts, for the test to enable and destroy
static void keep_channel(const char *remote_addr, dnp3_master_channel_t *channel, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    bool kept = state->channel == NULL;
    if (kept) {
        state->channel = channel;
    }
    unlock(state);
    if (!kept) {
        dnp3_master_channel_destroy(channel);
    }
}

static void accept_by_link_identity(const char *remote_addr, dnp3_accept_handler_t *acceptor, void *ctx)
{
    dnp3_accept_handler_get_link_identity(acceptor);
}

static void accept_identified(const char *remote_addr, uint16_t source, uint16_t destination, dnp3_identified_link_handler_t *acceptor,
                              void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->identified = true;
    unlock(state);
    dnp3_master_channel_config_t *config = NULL;
    dnp3_master_channel_config_create(MASTER_ADDRESS, &config);
    dnp3_identified_link_handler_accept(acceptor, DNP3_LINK_ERROR_MODE_CLOSE, config);
    dnp3_master_channel_config_destroy(config);
}

static void add_points(dnp3_database_t *db, void *ctx)
{
    dnp3_flags_t online = dnp3_flags_init(DNP3_FLAG_ONLINE);
    dnp3_database_add_binary_input(db, 0, DNP3_EVENT_CLASS_NONE, dnp3_binary_input_config_init());
    dnp3_database_update_binary_input(db, dnp3_binary_input_init(0, true, online, dnp3_timestamp_invalid_timestamp()),
                                      dnp3_update_options_detect_event());
}

static void record_binary_input(dnp3_header_info_t info, dnp3_binary_input_iterator_t *it, void *ctx)
{
    state_t *state = (state_t *)ctx;
    dnp3_binary_input_t *value;
    while ((value = dnp3_binary_input_iterator_next(it))) {
        if (value->index == 0) {
            lock(state);
            state->binary_value = value->value;
            unlock(state);
        }
    }
}

// holds the master's task until the test releases it
static void block_in_binary_input(dnp3_header_info_t info, dnp3_binary_input_iterator_t *it, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->handler_entered = true;
    unlock(state);
    // bounded so a broken shutdown can't hang the run; the test checks that it didn't time out
    bool released = wait_for(state, &is_released, "the handler's release");
    lock(state);
    state->handler_release_timed_out = !released;
    state->handler_exited = true;
    unlock(state);
}

static void on_read_complete(dnp3_nothing_t nothing, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->read_done = true;
    state->read_succeeded = true;
    unlock(state);
}

static void on_read_failure(dnp3_read_error_t error, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->read_done = true;
    unlock(state);
}

static void on_second_read_complete(dnp3_nothing_t nothing, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->second_read_done = true;
    unlock(state);
}

static void on_second_read_failure(dnp3_read_error_t error, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->second_read_done = true;
    state->second_read_shutdown = error == DNP3_READ_ERROR_SHUTDOWN;
    unlock(state);
}

// identifies one of the full-queue test's reads to its callbacks
typedef struct read_slot_t {
    state_t *state;
    int index;
} read_slot_t;

static void on_slot_read_complete(dnp3_nothing_t nothing, void *ctx)
{
    read_slot_t *slot = (read_slot_t *)ctx;
    lock(slot->state);
    slot->state->read_completed[slot->index]++;
    unlock(slot->state);
}

static void on_slot_read_failure(dnp3_read_error_t error, void *ctx)
{
    read_slot_t *slot = (read_slot_t *)ctx;
    lock(slot->state);
    slot->state->read_failed[slot->index]++;
    unlock(slot->state);
}

static void on_released(void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->releases++;
    unlock(state);
}

static int count_releases(state_t *state)
{
    lock(state);
    int releases = state->releases;
    unlock(state);
    return releases;
}

static void *add_poll(void *ctx)
{
    state_t *state = (state_t *)ctx;
    dnp3_poll_id_t poll;
    dnp3_read_request_t *request = dnp3_read_request_create();
    dnp3_read_request_add_classes(request, true, false, false, false);
    lock(state);
    state->call_starting = true;
    unlock(state);
    dnp3_param_error_t result = dnp3_master_channel_add_poll(state->channel, state->association, request, 60000, &poll);
    dnp3_read_request_destroy(request);
    lock(state);
    state->call_result = result;
    state->call_done = true;
    unlock(state);
    return NULL;
}

// ---- setup ----

// a builder of a channel of one outstation with no events and the test's points; the caller
// destroys the builder and the outstation
static dnp3_outstation_channel_builder_t *create_builder(bool unsolicited, dnp3_outstation_application_t application,
                                                         dnp3_outstation_t **outstation)
{
    dnp3_outstation_config_t *config = NULL;
    dnp3_outstation_config_create(OUTSTATION_ADDRESS, MASTER_ADDRESS, &config);
    dnp3_outstation_config_set_support_unsolicited(config, unsolicited);
    dnp3_database_config_t *database = dnp3_database_config_create(dnp3_event_buffer_config_no_events());
    dnp3_outstation_channel_builder_t *builder = dnp3_outstation_channel_builder_create();
    dnp3_outstation_channel_builder_add_outstation(builder, config, database, application, outstation);
    dnp3_database_config_destroy(database);
    dnp3_outstation_config_destroy(config);
    dnp3_database_transaction_t transaction = {.execute = &add_points};
    dnp3_outstation_transaction(*outstation, transaction);
    return builder;
}

// a builder of a server on `endpoint` with one enabled channel, whose one outstation has the test's
// points and calls `application`; the caller destroys what was created, also after a failure
static dnp3_param_error_t create_server_builder(const char *endpoint, dnp3_outstation_application_t application,
                                                dnp3_outstation_server_builder_t **server, dnp3_outstation_channel_t **channel,
                                                dnp3_outstation_t **outstation)
{
    dnp3_outstation_channel_builder_t *builder = create_builder(false, application, outstation);
    dnp3_tcp_server_config_t *tcp = NULL;
    dnp3_param_error_t err = dnp3_tcp_server_config_create(endpoint, &tcp);
    if (!err) {
        err = dnp3_outstation_server_builder_create(tcp, DNP3_LINK_ERROR_MODE_CLOSE, server);
    }
    if (!err) {
        dnp3_connection_state_listener_t listener = {0};
        dnp3_address_filter_t *filter = dnp3_address_filter_any();
        err = dnp3_outstation_server_builder_add_channel(*server, builder, filter, listener, channel);
        dnp3_address_filter_destroy(filter);
    }
    dnp3_tcp_server_config_destroy(tcp);
    dnp3_outstation_channel_builder_destroy(builder);
    // a channel starts disabled
    dnp3_outstation_channel_enable(*channel);
    return err;
}

static dnp3_param_error_t start_outstation_server(dnp3_runtime_t *runtime, const char *endpoint, dnp3_outstation_server_t **server,
                                                  dnp3_outstation_channel_t **channel, dnp3_outstation_t **outstation)
{
    dnp3_outstation_application_t application = {0};
    dnp3_outstation_server_builder_t *builder = NULL;
    dnp3_param_error_t err = create_server_builder(endpoint, application, &builder, channel, outstation);
    if (!err) {
        err = dnp3_outstation_server_start_tcp(runtime, builder, server);
    }
    dnp3_outstation_server_builder_destroy(builder);
    return err;
}

// enable `channel`, which starts disabled; true, so it reads in a chain of checks
static bool enable_master(dnp3_master_channel_t *channel)
{
    dnp3_master_channel_enable(channel);
    return true;
}

// the settings of a client of `endpoint`
static dnp3_param_error_t create_client_config(const char *endpoint, dnp3_tcp_client_config_t **client)
{
    dnp3_endpoint_list_t *endpoints = NULL;
    dnp3_param_error_t err = dnp3_endpoint_list_create(endpoint, &endpoints);
    if (!err) {
        err = dnp3_tcp_client_config_create(endpoints, client);
    }
    dnp3_endpoint_list_destroy(endpoints);
    return err;
}

// a listener that reports a client's states to `state`
static dnp3_client_state_listener_t client_listener(state_t *state)
{
    dnp3_client_state_listener_t listener = {.on_change = &on_client_state, .ctx = state};
    return listener;
}

static dnp3_param_error_t create_master_with_config(dnp3_runtime_t *runtime, const char *endpoint, state_t *state,
                                                    dnp3_master_channel_config_t *config, dnp3_read_handler_t read_handler,
                                                    dnp3_master_channel_t **channel, dnp3_association_id_t *association)
{
    dnp3_tcp_client_config_t *client = NULL;
    dnp3_param_error_t err = create_client_config(endpoint, &client);
    if (!err) {
        err = dnp3_master_channel_create_tcp_client(runtime, client, config, client_listener(state), channel);
    }
    dnp3_tcp_client_config_destroy(client);
    if (err) {
        return err;
    }
    // no startup integrity poll or unsolicited setup, so only the test's own requests are made
    dnp3_association_config_t *association_config = dnp3_association_config_create();
    // no startup integrity poll or unsolicited setup, so only the test's own requests are made
    dnp3_association_config_set_disable_unsol_classes(association_config, dnp3_event_classes_none());
    dnp3_association_config_set_enable_unsol_classes(association_config, dnp3_event_classes_none());
    dnp3_association_config_set_startup_integrity_classes(association_config, dnp3_classes_none());
    dnp3_master_application_t master_application = {0};
    err = dnp3_master_channel_add_association(*channel, OUTSTATION_ADDRESS, association_config, read_handler, master_application,
                                              association);
    dnp3_association_config_destroy(association_config);
    return err;
}

static dnp3_param_error_t create_master(dnp3_runtime_t *runtime, const char *endpoint, state_t *state, dnp3_read_handler_t read_handler,
                                        dnp3_master_channel_t **channel, dnp3_association_id_t *association)
{
    dnp3_master_channel_config_t *config = NULL;
    dnp3_param_error_t err = dnp3_master_channel_config_create(MASTER_ADDRESS, &config);
    if (!err) {
        err = create_master_with_config(runtime, endpoint, state, config, read_handler, channel, association);
    }
    dnp3_master_channel_config_destroy(config);
    return err;
}

static dnp3_param_error_t start_read(dnp3_master_channel_t *channel, dnp3_association_id_t association, state_t *state)
{
    dnp3_read_task_callback_t callback = {.on_complete = &on_read_complete, .on_failure = &on_read_failure, .ctx = state};
    dnp3_read_request_t *request = dnp3_read_request_create();
    dnp3_read_request_add_classes(request, true, false, false, false);
    dnp3_param_error_t err = dnp3_master_channel_read(channel, association, request, callback);
    dnp3_read_request_destroy(request);
    return err;
}

static dnp3_runtime_t *create_runtime(void)
{
    dnp3_runtime_t *runtime = NULL;
    dnp3_runtime_config_t config = dnp3_runtime_config_init();
    config.num_core_threads = 2;
    return dnp3_runtime_create(config, &runtime) ? NULL : runtime;
}

// starts a master server with the given handler, and an enabled outstation that connects to it and
// reports its connection to `state`; the caller destroys what was created, also after a failure
static bool connect_outstation(dnp3_runtime_t *runtime, const char *endpoint, dnp3_connection_handler_t handler, bool unsolicited,
                               state_t *state, dnp3_master_server_t **server, dnp3_outstation_channel_t **channel,
                               dnp3_outstation_t **outstation)
{
    bool ok = check(runtime != NULL, "create the runtime");
    if (ok) {
        dnp3_tcp_server_config_t *tcp = NULL;
        dnp3_link_id_config_t *link_id = dnp3_link_id_config_create();
        dnp3_param_error_t err = dnp3_tcp_server_config_create(endpoint, &tcp);
        if (!err) {
            err = dnp3_master_server_start_tcp(runtime, tcp, link_id, handler, server);
        }
        dnp3_link_id_config_destroy(link_id);
        dnp3_tcp_server_config_destroy(tcp);
        ok = check_param(err, DNP3_PARAM_ERROR_OK, "start the master server");
    }
    if (ok) {
        dnp3_tcp_client_config_t *client = NULL;
        dnp3_outstation_application_t application = {0};
        dnp3_outstation_channel_builder_t *builder = create_builder(unsolicited, application, outstation);
        dnp3_param_error_t err = create_client_config(endpoint, &client);
        if (!err) {
            err = dnp3_outstation_channel_create_tcp_client(runtime, client, builder, client_listener(state), channel);
        }
        ok = check_param(err, DNP3_PARAM_ERROR_OK, "create the outstation");
        dnp3_outstation_channel_builder_destroy(builder);
        dnp3_tcp_client_config_destroy(client);
    }
    if (ok) {
        dnp3_outstation_channel_enable(*channel);
    }
    return ok;
}

// ---- tests ----

// connects an outstation to a master server with the given handler, and waits for the server to
// close the connection. The outstation's null unsolicited response is the frame a server that
// identifies the link reads; such a server must identify the outstation before closing.
static bool server_closes_the_connection(dnp3_connection_handler_t handler, const char *endpoint)
{
    state_t state;
    init_state(&state);
    handler.ctx = &state;
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_master_server_t *server = NULL;
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_outstation_t *outstation = NULL;

    bool ok = connect_outstation(runtime, endpoint, handler, true, &state, &server, &channel, &outstation);
    ok = ok && wait_for(&state, &is_connected, "the outstation to connect") &&
         wait_for(&state, &is_disconnected_after_connect, "the server to close the connection");
    if (handler.accept_with_link_id) {
        lock(&state);
        ok = ok && check(state.identified, "the server identifies the outstation before closing");
        unlock(&state);
    }

    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    dnp3_master_server_destroy(server);
    dnp3_runtime_destroy(runtime);
    return ok;
}

// catches an outstation channel destructor that shuts the channel down, and an outstation that
// doesn't keep its channel running: with only the outstation's wrapper left, the channel still
// answers a read, and once that is destroyed too, it closes its connection
static bool a_channel_runs_until_its_last_wrapper_is_destroyed(void)
{
    const char *endpoint = "127.0.0.1:20148";
    state_t state;
    init_state(&state);
    dnp3_connection_handler_t handler = {.accept = &accept_any, .start = &keep_channel, .ctx = &state};
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_master_server_t *server = NULL;
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_outstation_t *outstation = NULL;

    bool ok = connect_outstation(runtime, endpoint, handler, false, &state, &server, &channel, &outstation);
    ok = ok && wait_for(&state, &has_channel, "the master server to start a channel") && enable_master(state.channel) &&
         wait_for(&state, &is_connected, "the outstation to connect");

    dnp3_outstation_channel_destroy(channel);
    if (ok) {
        dnp3_association_config_t *association_config = dnp3_association_config_create();
        // no startup integrity poll or unsolicited setup, so only the test's own read is made
        dnp3_association_config_set_disable_unsol_classes(association_config, dnp3_event_classes_none());
        dnp3_association_config_set_enable_unsol_classes(association_config, dnp3_event_classes_none());
        dnp3_association_config_set_startup_integrity_classes(association_config, dnp3_classes_none());
        dnp3_read_handler_t read_handler = {.handle_binary_input = &record_binary_input, .ctx = &state};
        dnp3_master_application_t master_application = {0};
        dnp3_association_id_t association;
        dnp3_param_error_t err = dnp3_master_channel_add_association(state.channel, OUTSTATION_ADDRESS, association_config, read_handler,
                                                                     master_application, &association);
        dnp3_association_config_destroy(association_config);
        ok = check_param(err, DNP3_PARAM_ERROR_OK, "add the association") &&
             check_param(start_read(state.channel, association, &state), DNP3_PARAM_ERROR_OK, "start the read") &&
             wait_for(&state, &is_read_done, "the read");
    }
    if (ok) {
        lock(&state);
        ok = check(state.read_succeeded && state.binary_value, "the channel answers while only its outstation's wrapper lives");
        unlock(&state);
    }
    dnp3_outstation_destroy(outstation);
    ok = ok && wait_for(&state, &is_disconnected_after_connect, "the outstation to disconnect");

    dnp3_master_channel_destroy(state.channel);
    dnp3_master_server_destroy(server);
    dnp3_runtime_destroy(runtime);
    return ok;
}

// catches a server that leaks a channel nothing takes ownership of: with no start callback, the
// session would wait forever with the outstation's connection open
static bool null_start_callback_releases_the_channel(void)
{
    dnp3_connection_handler_t handler = {.accept = &accept_any};
    return server_closes_the_connection(handler, "127.0.0.1:20141");
}

// the same for a connection accepted by its link identity, which takes a separate path
static bool null_start_with_link_id_callback_releases_the_channel(void)
{
    dnp3_connection_handler_t handler = {.accept = &accept_by_link_identity, .accept_with_link_id = &accept_identified};
    return server_closes_the_connection(handler, "127.0.0.1:20146");
}

// catches a destructor that doesn't stop the channel: the queued read would then succeed instead of
// failing with shutdown
static bool destroying_a_channel_stops_it_and_fails_queued_requests(void)
{
    state_t state;
    init_state(&state);
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *outstation_channel = NULL;
    dnp3_outstation_t *outstation = NULL;
    dnp3_association_id_t association;
    dnp3_read_handler_t read_handler = {.handle_binary_input = &block_in_binary_input, .ctx = &state};
    dnp3_read_task_callback_t second = {.on_complete = &on_second_read_complete, .on_failure = &on_second_read_failure, .ctx = &state};

    bool ok = check(runtime != NULL, "create the runtime") &&
              check_param(start_outstation_server(runtime, "127.0.0.1:20145", &server, &outstation_channel, &outstation), DNP3_PARAM_ERROR_OK,
                          "start the outstation server") &&
              check_param(create_master(runtime, "127.0.0.1:20145", &state, read_handler, &state.channel, &association),
                          DNP3_PARAM_ERROR_OK, "create the master") &&
              enable_master(state.channel) &&
              wait_for(&state, &is_connected, "the master to connect") &&
              // the master's task is held in the read handler, so the second read waits behind it
              check_param(start_read(state.channel, association, &state), DNP3_PARAM_ERROR_OK, "start the first read") &&
              wait_for(&state, &is_handler_entered, "the read handler");
    if (ok) {
        dnp3_read_request_t *request = dnp3_read_request_create();
        dnp3_read_request_add_classes(request, true, false, false, false);
        ok = check_param(dnp3_master_channel_read(state.channel, association, request, second), DNP3_PARAM_ERROR_OK,
                         "start the second read");
        dnp3_read_request_destroy(request);
    }
    if (state.channel) {
        dnp3_master_channel_destroy(state.channel);
    }

    lock(&state);
    state.handler_released = true;
    unlock(&state);
    if (ok) {
        ok = wait_for(&state, &is_second_read_done, "the second read");
        lock(&state);
        ok = ok && check(state.second_read_shutdown, "the second read fails with shutdown");
        unlock(&state);
    }

    dnp3_outstation_channel_destroy(outstation_channel);
    dnp3_outstation_destroy(outstation);
    dnp3_outstation_server_destroy(server);
    dnp3_runtime_destroy(runtime);
    return ok;
}

// catches a channel or outstation destructor that stops a channel its server holds, and a server or
// builder that doesn't hold its channels: here nothing else does, from before the start
static bool destroying_the_wrappers_of_a_server_owned_channel_leaves_it_running(void)
{
    state_t state;
    init_state(&state);
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_outstation_application_t application = {0};
    dnp3_outstation_server_builder_t *builder = NULL;
    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *outstation_channel = NULL;
    dnp3_outstation_t *outstation = NULL;
    dnp3_master_channel_t *channel = NULL;
    dnp3_association_id_t association;
    dnp3_read_handler_t read_handler = {.handle_binary_input = &record_binary_input, .ctx = &state};

    bool ok = check(runtime != NULL, "create the runtime") &&
              check_param(create_server_builder("127.0.0.1:20142", application, &builder, &outstation_channel, &outstation),
                          DNP3_PARAM_ERROR_OK, "create the server's builder");
    dnp3_outstation_channel_destroy(outstation_channel);
    dnp3_outstation_destroy(outstation);
    ok = ok && check_param(dnp3_outstation_server_start_tcp(runtime, builder, &server), DNP3_PARAM_ERROR_OK, "start the server");
    dnp3_outstation_server_builder_destroy(builder);

    ok = ok && check_param(create_master(runtime, "127.0.0.1:20142", &state, read_handler, &channel, &association), DNP3_PARAM_ERROR_OK,
                           "create the master") &&
         enable_master(channel) &&
         wait_for(&state, &is_connected, "the master to connect") &&
         check_param(start_read(channel, association, &state), DNP3_PARAM_ERROR_OK, "start the read") &&
         wait_for(&state, &is_read_done, "the read");
    if (ok) {
        lock(&state);
        ok = check(state.read_succeeded && state.binary_value, "the outstation answers the read");
        unlock(&state);
    }

    dnp3_master_channel_destroy(channel);
    dnp3_outstation_server_destroy(server);
    dnp3_runtime_destroy(runtime);
    return ok;
}

// catches a start that ignores or retries a failure to bind, that leaves its builder usable, or that
// leaves a channel's task running: the channel and outstation are still held here, so only a task that
// was dropped, or never spawned, has released the application's callbacks
static bool a_busy_port_fails_the_start_and_leaves_nothing_running(void)
{
    state_t state;
    init_state(&state);
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_outstation_server_t *first = NULL;
    dnp3_outstation_channel_t *first_channel = NULL;
    dnp3_outstation_t *first_outstation = NULL;
    dnp3_outstation_server_builder_t *builder = NULL;
    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_outstation_t *outstation = NULL;
    dnp3_outstation_application_t application = {.on_destroy = &on_released, .ctx = &state};

    bool ok = check(runtime != NULL, "create the runtime") &&
              check_param(start_outstation_server(runtime, "127.0.0.1:0", &first, &first_channel, &first_outstation), DNP3_PARAM_ERROR_OK,
                          "start the first server");
    if (ok) {
        char endpoint[32];
        snprintf(endpoint, sizeof(endpoint), "127.0.0.1:%u", (unsigned)dnp3_outstation_server_get_local_port(first));
        ok = check_param(create_server_builder(endpoint, application, &builder, &channel, &outstation), DNP3_PARAM_ERROR_OK,
                         "create the second server's builder");
    }
    ok = ok && check(count_releases(&state) == 0, "the builder holds the application") &&
         check_param(dnp3_outstation_server_start_tcp(runtime, builder, &server), DNP3_PARAM_ERROR_SERVER_BIND_ERROR,
                     "start a server on a busy port") &&
         check(count_releases(&state) == 1, "the failed start releases the application once") &&
         check_param(dnp3_outstation_server_start_tcp(runtime, builder, &server), DNP3_PARAM_ERROR_CONSUMED,
                     "start a server from a used-up builder");

    dnp3_outstation_server_builder_destroy(builder);
    dnp3_outstation_server_destroy(server);
    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    dnp3_outstation_server_destroy(first);
    dnp3_outstation_channel_destroy(first_channel);
    dnp3_outstation_destroy(first_outstation);
    dnp3_runtime_destroy(runtime);
    return ok && check(count_releases(&state) == 1, "nothing releases the application again");
}

// catches a shutdown that waits for calls already in progress, which here would wait for a read
// handler that is only released after shutdown returns
static bool shutdown_overlaps_a_call_in_progress(void)
{
    state_t state;
    init_state(&state);
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *outstation_channel = NULL;
    dnp3_outstation_t *outstation = NULL;
    dnp3_read_handler_t read_handler = {.handle_binary_input = &block_in_binary_input, .ctx = &state};
    pthread_t thread;
    bool started = false;

    bool ok = check(runtime != NULL, "create the runtime") &&
              check_param(start_outstation_server(runtime, "127.0.0.1:20143", &server, &outstation_channel, &outstation), DNP3_PARAM_ERROR_OK,
                          "start the outstation server") &&
              check_param(create_master(runtime, "127.0.0.1:20143", &state, read_handler, &state.channel, &state.association),
                          DNP3_PARAM_ERROR_OK, "create the master") &&
              enable_master(state.channel) &&
              wait_for(&state, &is_connected, "the master to connect") &&
              // the master's task is held in the read handler
              check_param(start_read(state.channel, state.association, &state), DNP3_PARAM_ERROR_OK, "start the read") &&
              wait_for(&state, &is_handler_entered, "the read handler") &&
              // a call in progress: it waits for the master's task
              check(pthread_create(&thread, NULL, &add_poll, &state) == 0, "start the call");
    started = ok;
    if (started && !wait_for(&state, &is_call_starting, "the call to start")) {
        fail_now();
    }

    if (ok) {
        // the call publishes its request on the helper thread, without a worker, so by now it's
        // queued behind the read that the handler is holding
        sleep_ms(200);
        dnp3_master_channel_shutdown(state.channel);
        ok = check_param(dnp3_master_channel_remove_association(state.channel, state.association), DNP3_PARAM_ERROR_ALREADY_SHUTDOWN,
                         "a call after shutdown") &&
             // these never fail: after a shutdown they do nothing
             check_param(dnp3_master_channel_set_decode_level(state.channel, dnp3_decode_level_nothing()), DNP3_PARAM_ERROR_OK,
                         "set the decode level after shutdown");
        dnp3_master_channel_enable(state.channel);
        dnp3_master_channel_disable(state.channel);
        dnp3_master_channel_shutdown(state.channel);
    }

    lock(&state);
    state.handler_released = true;
    unlock(&state);
    if (started) {
        if (!wait_for(&state, &is_call_done, "the call in progress")) {
            fail_now();
        }
        pthread_join(thread, NULL);
        lock(&state);
        ok = ok && check_param(state.call_result, DNP3_PARAM_ERROR_ALREADY_SHUTDOWN, "the call in progress");
        unlock(&state);
    }
    if (ok) {
        if (!wait_for(&state, &is_handler_exited, "the read handler to return")) {
            fail_now();
        }
        // a shutdown that waited for the call could only return once the handler gave up waiting
        lock(&state);
        ok = check(!state.handler_release_timed_out, "the handler was released, not timed out");
        unlock(&state);
    }

    dnp3_master_channel_destroy(state.channel);
    dnp3_outstation_channel_destroy(outstation_channel);
    dnp3_outstation_destroy(outstation);
    dnp3_outstation_server_destroy(server);
    dnp3_runtime_destroy(runtime);
    return ok;
}

// catches requests buffered outside the channel's queue, as spawned tasks would be, and a refused
// request whose callback still runs: with the master held in a read handler, two reads fill a
// queue of two, so the next is refused synchronously and its callback is never called
static bool a_full_request_queue_refuses_the_request(void)
{
    state_t state;
    init_state(&state);
    dnp3_runtime_t *runtime = create_runtime();
    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *outstation_channel = NULL;
    dnp3_outstation_t *outstation = NULL;
    dnp3_master_channel_t *channel = NULL;
    dnp3_association_id_t association;
    dnp3_read_handler_t read_handler = {.handle_binary_input = &block_in_binary_input, .ctx = &state};
    dnp3_master_channel_config_t *config = NULL;
    dnp3_master_channel_config_create(MASTER_ADDRESS, &config);
    dnp3_master_channel_config_set_request_queue_size(config, 2);
    read_slot_t slots[3] = {{&state, 0}, {&state, 1}, {&state, 2}};
    dnp3_read_task_callback_t callbacks[3];
    for (int i = 0; i < 3; i++) {
        callbacks[i] = (dnp3_read_task_callback_t){.on_complete = &on_slot_read_complete, .on_failure = &on_slot_read_failure, .ctx = &slots[i]};
    }

    bool ok = check(runtime != NULL, "create the runtime") &&
              check_param(start_outstation_server(runtime, "127.0.0.1:20147", &server, &outstation_channel, &outstation), DNP3_PARAM_ERROR_OK,
                          "start the outstation server") &&
              check_param(create_master_with_config(runtime, "127.0.0.1:20147", &state, config, read_handler, &channel, &association),
                          DNP3_PARAM_ERROR_OK, "create the master") &&
              enable_master(channel) &&
              wait_for(&state, &is_connected, "the master to connect") &&
              // the master's task is held in the read handler, so it takes nothing from its queue
              check_param(start_read(channel, association, &state), DNP3_PARAM_ERROR_OK, "start the held read") &&
              wait_for(&state, &is_handler_entered, "the read handler");
    if (ok) {
        dnp3_read_request_t *request = dnp3_read_request_create();
        dnp3_read_request_add_classes(request, true, false, false, false);
        ok = check_param(dnp3_master_channel_read(channel, association, request, callbacks[0]), DNP3_PARAM_ERROR_OK, "queue the first read") &&
             check_param(dnp3_master_channel_read(channel, association, request, callbacks[1]), DNP3_PARAM_ERROR_OK, "queue the second read") &&
             check_param(dnp3_master_channel_read(channel, association, request, callbacks[2]), DNP3_PARAM_ERROR_TOO_MANY_REQUESTS,
                         "a read on a full queue");
        dnp3_read_request_destroy(request);
    }

    lock(&state);
    state.handler_released = true;
    unlock(&state);
    ok = ok && wait_for(&state, &are_queued_reads_done, "the queued reads");

    dnp3_master_channel_destroy(channel);
    dnp3_outstation_channel_destroy(outstation_channel);
    dnp3_outstation_destroy(outstation);
    dnp3_outstation_server_destroy(server);
    // nothing can call a callback once the runtime is gone, so a late call to the refused one shows up here
    dnp3_master_channel_config_destroy(config);
    dnp3_runtime_destroy(runtime);
    return ok && check(state.read_completed[0] == 1 && state.read_failed[0] == 0, "the first queued read succeeds once") &&
           check(state.read_completed[1] == 1 && state.read_failed[1] == 0, "the second queued read succeeds once") &&
           check(state.read_completed[2] == 0 && state.read_failed[2] == 0, "the refused read's callbacks are never called");
}

int main(void)
{
    bool ok = true;
    ok = null_start_callback_releases_the_channel() && ok;
    ok = null_start_with_link_id_callback_releases_the_channel() && ok;
    ok = destroying_a_channel_stops_it_and_fails_queued_requests() && ok;
    ok = a_full_request_queue_refuses_the_request() && ok;
    ok = destroying_the_wrappers_of_a_server_owned_channel_leaves_it_running() && ok;
    ok = a_busy_port_fails_the_start_and_leaves_nothing_running() && ok;
    ok = a_channel_runs_until_its_last_wrapper_is_destroyed() && ok;
    ok = shutdown_overlaps_a_call_in_progress() && ok;
    printf(ok ? "lifecycle test passed\n" : "lifecycle test failed\n");
    return ok ? 0 : 1;
}
