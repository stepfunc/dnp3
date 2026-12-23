// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// Smoke test of the C bindings: two outstations on one channel and a master in one process,
// talking over TCP loopback. It checks that the library loads and that calls, callbacks and async
// completions cross the boundary: a class 0 read of each outstation returns that outstation's
// values, and a direct operate reaches the outstation's control handler.

#include "dnp3.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#include <time.h>
#endif

#define ENDPOINT "127.0.0.1:20101"
#define OUTSTATION_ADDRESS 1024
#define SECOND_OUTSTATION_ADDRESS 1025
#define MASTER_ADDRESS 1
#define WAIT_TIMEOUT_MS 10000

typedef enum result_t { RESULT_PENDING, RESULT_SUCCESS, RESULT_FAILURE } result_t;

// written by callbacks on the runtime's threads, read by the test thread
typedef struct state_t {
#ifdef _WIN32
    CRITICAL_SECTION lock;
#else
    pthread_mutex_t lock;
#endif
    bool connected;
    bool binary_received;
    bool binary_value;
    bool analog_received;
    double analog_value;
    result_t read_result;
    result_t command_result;
    result_t assign_result;
    dnp3_empty_response_error_t assign_error;
    bool control_received;
    uint16_t control_index;
    dnp3_op_type_t control_op_type;
    uint8_t control_count;
    uint32_t control_on_time;
    uint32_t control_off_time;
    dnp3_operate_type_t operate_type;
} state_t;

static void lock(state_t *state)
{
#ifdef _WIN32
    EnterCriticalSection(&state->lock);
#else
    pthread_mutex_lock(&state->lock);
#endif
}

static void unlock(state_t *state)
{
#ifdef _WIN32
    LeaveCriticalSection(&state->lock);
#else
    pthread_mutex_unlock(&state->lock);
#endif
}

static uint64_t now_ms(void)
{
#ifdef _WIN32
    return GetTickCount64();
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
#endif
}

static void sleep_ms(unsigned ms)
{
#ifdef _WIN32
    Sleep(ms);
#else
    struct timespec ts = {.tv_sec = ms / 1000, .tv_nsec = (long)(ms % 1000) * 1000000};
    nanosleep(&ts, NULL);
#endif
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
static bool read_done(const state_t *state) { return state->read_result != RESULT_PENDING; }
static bool command_done(const state_t *state) { return state->command_result != RESULT_PENDING; }
static bool assign_done(const state_t *state) { return state->assign_result != RESULT_PENDING; }

static bool check(bool condition, const char *what)
{
    if (!condition) {
        fprintf(stderr, "check failed: %s\n", what);
    }
    return condition;
}

static bool check_param(dnp3_param_error_t err, const char *what)
{
    if (err != DNP3_PARAM_ERROR_OK) {
        fprintf(stderr, "%s failed: %s\n", what, dnp3_param_error_to_string(err));
        return false;
    }
    return true;
}

// the values of an outstation's points
typedef struct points_t {
    bool binary;
    double analog;
} points_t;

static const points_t first_points = {.binary = true, .analog = 42.0};
static const points_t second_points = {.binary = false, .analog = 7.0};

// ---- outstation callbacks ----

// adds the points, with the values of the points_t the context points to
static void add_points(dnp3_database_t *db, void *ctx)
{
    const points_t *points = (const points_t *)ctx;
    dnp3_flags_t online = dnp3_flags_init(DNP3_FLAG_ONLINE);
    dnp3_database_add_binary_input(db, 0, DNP3_EVENT_CLASS_NONE, dnp3_binary_input_config_init());
    dnp3_database_add_analog_input(db, 0, DNP3_EVENT_CLASS_NONE, dnp3_analog_input_config_init());
    dnp3_database_update_binary_input(db, dnp3_binary_input_init(0, points->binary, online, dnp3_timestamp_invalid_timestamp()),
                                      dnp3_update_options_detect_event());
    dnp3_database_update_analog_input(db, dnp3_analog_input_init(0, points->analog, online, dnp3_timestamp_invalid_timestamp()),
                                      dnp3_update_options_detect_event());
}

static dnp3_command_status_t operate_g12v1(dnp3_group12_var1_t control, uint16_t index, dnp3_operate_type_t op_type,
                                           dnp3_database_handle_t *database, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->control_received = true;
    state->control_index = index;
    state->control_op_type = control.code.op_type;
    state->control_count = control.count;
    state->control_on_time = control.on_time;
    state->control_off_time = control.off_time;
    state->operate_type = op_type;
    unlock(state);
    return DNP3_COMMAND_STATUS_SUCCESS;
}

// ---- master callbacks ----

static void on_client_state(dnp3_client_state_t client_state, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->connected = client_state == DNP3_CLIENT_STATE_CONNECTED;
    unlock(state);
}

static void handle_binary_input(dnp3_header_info_t info, dnp3_binary_input_iterator_t *it, void *ctx)
{
    state_t *state = (state_t *)ctx;
    dnp3_binary_input_t *value = NULL;
    while ((value = dnp3_binary_input_iterator_next(it))) {
        if (value->index == 0) {
            lock(state);
            state->binary_received = true;
            state->binary_value = value->value;
            unlock(state);
        }
    }
}

static void handle_analog_input(dnp3_header_info_t info, dnp3_analog_input_iterator_t *it, void *ctx)
{
    state_t *state = (state_t *)ctx;
    dnp3_analog_input_t *value = NULL;
    while ((value = dnp3_analog_input_iterator_next(it))) {
        if (value->index == 0) {
            lock(state);
            state->analog_received = true;
            state->analog_value = value->value;
            unlock(state);
        }
    }
}

static void on_read_complete(dnp3_nothing_t nothing, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->read_result = RESULT_SUCCESS;
    unlock(state);
}

static void on_read_failure(dnp3_read_error_t error, void *ctx)
{
    state_t *state = (state_t *)ctx;
    fprintf(stderr, "read failed: %s\n", dnp3_read_error_to_string(error));
    lock(state);
    state->read_result = RESULT_FAILURE;
    unlock(state);
}

static void on_command_complete(dnp3_nothing_t nothing, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->command_result = RESULT_SUCCESS;
    unlock(state);
}

static void on_command_failure(dnp3_command_error_t error, void *ctx)
{
    state_t *state = (state_t *)ctx;
    fprintf(stderr, "command failed: %s\n", dnp3_command_error_to_string(error));
    lock(state);
    state->command_result = RESULT_FAILURE;
    unlock(state);
}

static void on_assign_complete(dnp3_nothing_t nothing, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->assign_result = RESULT_SUCCESS;
    unlock(state);
}

static void on_assign_failure(dnp3_empty_response_error_t error, void *ctx)
{
    state_t *state = (state_t *)ctx;
    lock(state);
    state->assign_result = RESULT_FAILURE;
    state->assign_error = error;
    unlock(state);
}

// ---- test ----

// add an outstation at `address` whose points have the values of `points`
static dnp3_param_error_t add_outstation(dnp3_outstation_builder_t *builder, uint16_t address, const points_t *points,
                                         dnp3_outstation_application_t application, dnp3_outstation_t **outstation)
{
    dnp3_outstation_config_t *config = NULL;
    dnp3_param_error_t err = dnp3_outstation_config_create(address, MASTER_ADDRESS, &config);
    // a buffer size below the minimum is raised to it, not refused
    if (!err) {
        err = dnp3_outstation_config_set_solicited_buffer_size(config, 0);
    }
    if (!err) {
        err = dnp3_outstation_config_set_unsolicited_buffer_size(config, 0);
    }
    if (err) {
        dnp3_outstation_config_destroy(config);
        return err;
    }
    dnp3_database_config_t *database = dnp3_database_config_create(dnp3_event_buffer_config_no_events());
    err = dnp3_outstation_builder_add_outstation(builder, config, database, application, outstation);
    dnp3_database_config_destroy(database);
    dnp3_outstation_config_destroy(config);
    if (!err) {
        dnp3_database_transaction_t transaction = {.execute = &add_points, .ctx = (void *)points};
        dnp3_outstation_transaction(*outstation, transaction);
    }
    return err;
}

// a channel the server serves for 127.0.0.2, which the master never connects from
static bool add_other_channel(dnp3_outstation_server_t *server)
{
    dnp3_address_filter_t *filter = NULL;
    if (!check_param(dnp3_address_filter_create("127.0.0.2", &filter), "create the other channel's filter")) {
        return false;
    }
    dnp3_outstation_builder_t *builder = dnp3_outstation_builder_create();
    dnp3_connection_state_listener_t listener = {0};
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_param_error_t err = dnp3_outstation_server_add_channel(server, builder, filter, listener, &channel);
    dnp3_address_filter_destroy(filter);
    dnp3_outstation_builder_destroy(builder);
    // the server holds the channel
    dnp3_outstation_channel_destroy(channel);
    return check_param(err, "add the other channel");
}

// two outstations on one channel: the first answers at OUTSTATION_ADDRESS, the second at
// SECOND_OUTSTATION_ADDRESS
static bool start_outstations(dnp3_runtime_t *runtime, state_t *state, dnp3_outstation_server_t **server,
                              dnp3_outstation_channel_t **channel, dnp3_outstation_t **first, dnp3_outstation_t **second)
{
    dnp3_tcp_server_t *tcp = NULL;
    if (!check_param(dnp3_tcp_server_create(ENDPOINT, &tcp), "create the TCP server")) {
        return false;
    }
    dnp3_param_error_t err = dnp3_outstation_server_create(runtime, tcp, DNP3_LINK_ERROR_MODE_CLOSE, server);
    dnp3_tcp_server_destroy(tcp);
    if (!check_param(err, "create the outstation server") || !add_other_channel(*server)) {
        return false;
    }

    dnp3_outstation_builder_t *builder = dnp3_outstation_builder_create();
    dnp3_outstation_application_t controls = {.operate_g12v1 = &operate_g12v1, .ctx = state};
    dnp3_outstation_application_t no_controls = {0};
    dnp3_outstation_t *duplicate = NULL;
    // catches a refused outstation that consumes the builder: the channel would then fail to start
    bool ok = check_param(add_outstation(builder, OUTSTATION_ADDRESS, &first_points, controls, first), "add the first outstation") &&
              check(add_outstation(builder, OUTSTATION_ADDRESS, &second_points, no_controls, &duplicate) ==
                        DNP3_PARAM_ERROR_OUTSTATION_DUPLICATE_ADDRESS,
                    "a second outstation at the same address is refused") &&
              check_param(add_outstation(builder, SECOND_OUTSTATION_ADDRESS, &second_points, no_controls, second),
                          "add the second outstation") &&
              // a write timeout of zero is raised to 1 ms, not refused
              check_param(dnp3_outstation_builder_set_write_timeout(builder, 0), "set a write timeout of zero") &&
              check_param(dnp3_outstation_builder_set_write_timeout(builder, 10000), "set the channel's write timeout") &&
              // a buffer size below the minimum is raised to it, not refused
              check_param(dnp3_outstation_builder_set_rx_buffer_size(builder, 0), "set the channel's receive buffer size");
    if (ok) {
        dnp3_connection_state_listener_t listener = {0};
        dnp3_address_filter_t *any = dnp3_address_filter_any();
        // catches a refusal that consumes the builder: the next call would fail with consumed
        ok = check(dnp3_outstation_server_add_channel(*server, builder, any, listener, channel) == DNP3_PARAM_ERROR_ADDRESS_FILTER_CONFLICT,
                   "a filter that overlaps the other channel's is refused");
        dnp3_address_filter_destroy(any);
    }
    if (ok) {
        dnp3_connection_state_listener_t listener = {0};
        dnp3_address_filter_t *filter = NULL;
        err = dnp3_address_filter_create("127.0.0.1", &filter);
        if (!err) {
            err = dnp3_outstation_server_add_channel(*server, builder, filter, listener, channel);
        }
        dnp3_address_filter_destroy(filter);
        // the started channel took the builder: what's left only reports that it was consumed
        ok = check_param(err, "add the channel") &&
             check(dnp3_outstation_builder_set_write_timeout(builder, 10000) == DNP3_PARAM_ERROR_CONSUMED, "a started builder is consumed") &&
             check(dnp3_outstation_builder_set_rx_buffer_size(builder, 0) == DNP3_PARAM_ERROR_CONSUMED,
                   "a started builder is consumed whatever the buffer size");
    }
    dnp3_outstation_builder_destroy(builder);
    dnp3_outstation_destroy(duplicate);
    if (!ok) {
        return false;
    }

    if (!check_param(dnp3_outstation_server_bind(*server), "bind the server")) {
        return false;
    }
    // a channel starts disabled
    dnp3_outstation_channel_enable(*channel);
    return true;
}

static bool start_master(dnp3_runtime_t *runtime, state_t *state, dnp3_master_channel_t **channel, dnp3_association_id_t *first,
                         dnp3_association_id_t *second)
{
    dnp3_client_state_listener_t listener = {.on_change = &on_client_state, .ctx = state};
    dnp3_endpoint_list_t *endpoints = NULL;
    dnp3_tcp_client_t *client = NULL;
    dnp3_param_error_t err = dnp3_endpoint_list_create(ENDPOINT, &endpoints);
    if (!err) {
        err = dnp3_tcp_client_create(endpoints, &client);
    }
    dnp3_endpoint_list_destroy(endpoints);
    if (!check_param(err, "create the client")) {
        return false;
    }
    dnp3_tcp_client_set_listener(client, listener);
    dnp3_master_channel_config_t *channel_config = NULL;
    err = dnp3_master_channel_config_create(MASTER_ADDRESS, &channel_config);
    // a write timeout of zero is raised to 1 ms, not refused
    if (!err) {
        err = dnp3_master_channel_config_set_write_timeout(channel_config, 0);
    }
    if (!err) {
        err = dnp3_master_channel_config_set_write_timeout(channel_config, 10000);
    }
    // a buffer size below the minimum is raised to it, not refused
    if (!err) {
        err = dnp3_master_channel_config_set_tx_buffer_size(channel_config, 0);
    }
    if (!err) {
        err = dnp3_master_channel_config_set_rx_buffer_size(channel_config, 0);
    }
    if (!err) {
        err = dnp3_master_channel_start_tcp_client(runtime, channel_config, client, channel);
    }
    // the channel took the client: what's left only reports that it was consumed
    bool consumed = err == DNP3_PARAM_ERROR_OK &&
                    check(dnp3_tcp_client_set_no_delay(client, false) == DNP3_PARAM_ERROR_CONSUMED,
                          "a client a master started on is consumed");
    dnp3_master_channel_config_destroy(channel_config);
    dnp3_tcp_client_destroy(client);
    if (!check_param(err, "start the master channel") || !consumed) {
        return false;
    }

    dnp3_association_config_t *config = dnp3_association_config_create();
    // no startup integrity poll or unsolicited setup, so only the test's own requests are made
    dnp3_association_config_set_disable_unsol_classes(config, dnp3_event_classes_none());
    dnp3_association_config_set_enable_unsol_classes(config, dnp3_event_classes_none());
    dnp3_association_config_set_startup_integrity_classes(config, dnp3_classes_none());
    dnp3_read_handler_t read_handler = {
        .handle_binary_input = &handle_binary_input,
        .handle_analog_input = &handle_analog_input,
        .ctx = state,
    };
    dnp3_master_application_t master_application = {0};
    err = dnp3_master_channel_add_association(*channel, OUTSTATION_ADDRESS, config, read_handler, master_application, first);
    if (!err) {
        err = dnp3_master_channel_add_association(*channel, SECOND_OUTSTATION_ADDRESS, config, read_handler,
                                                  master_application, second);
    }
    dnp3_association_config_destroy(config);
    if (!check_param(err, "add the associations")) {
        return false;
    }

    // a master starts disabled
    dnp3_master_channel_enable(*channel);
    return true;
}

// a class 0 read of `association` returns `expected`
static bool read_class0(dnp3_master_channel_t *channel, dnp3_association_id_t association, state_t *state, const points_t *expected)
{
    lock(state);
    state->read_result = RESULT_PENDING;
    state->binary_received = false;
    state->analog_received = false;
    unlock(state);

    dnp3_read_task_callback_t callback = {
        .on_complete = &on_read_complete,
        .on_failure = &on_read_failure,
        .ctx = state,
    };
    dnp3_read_request_t *request = dnp3_read_request_create();
    dnp3_read_request_add_classes(request, true, false, false, false);
    dnp3_param_error_t err = dnp3_master_channel_read(channel, association, request, callback);
    dnp3_read_request_destroy(request);
    if (!check_param(err, "start the read") || !wait_for(state, &read_done, "the read")) {
        return false;
    }

    lock(state);
    bool ok = check(state->read_result == RESULT_SUCCESS, "the read succeeds") &&
              check(state->binary_received && state->binary_value == expected->binary, "binary input 0 has the outstation's value") &&
              check(state->analog_received && state->analog_value == expected->analog, "analog input 0 has the outstation's value");
    unlock(state);
    return ok;
}

static bool direct_operate(dnp3_master_channel_t *channel, dnp3_association_id_t association, state_t *state)
{
    dnp3_command_task_callback_t callback = {
        .on_complete = &on_command_complete,
        .on_failure = &on_command_failure,
        .ctx = state,
    };
    dnp3_command_set_t *commands = dnp3_command_set_create();
    dnp3_command_set_add_g12_v1_u16(
        commands, 0, dnp3_group12_var1_init(dnp3_control_code_init(DNP3_TRIP_CLOSE_CODE_NUL, false, DNP3_OP_TYPE_LATCH_ON), 1, 1000, 2000));
    dnp3_param_error_t err = dnp3_master_channel_operate(channel, association, DNP3_COMMAND_MODE_DIRECT_OPERATE, commands, callback);
    dnp3_command_set_destroy(commands);
    if (!check_param(err, "start the operate") || !wait_for(state, &command_done, "the operate")) {
        return false;
    }

    lock(state);
    bool ok = check(state->command_result == RESULT_SUCCESS, "the operate succeeds") &&
              check(state->control_received, "the outstation receives the control") &&
              check(state->control_index == 0, "the control is for index 0") &&
              check(state->control_op_type == DNP3_OP_TYPE_LATCH_ON, "the control is latch on") &&
              check(state->control_count == 1 && state->control_on_time == 1000 && state->control_off_time == 2000,
                    "the control has count 1, on time 1000 and off time 2000") &&
              check(state->operate_type == DNP3_OPERATE_TYPE_DIRECT_OPERATE, "the control is a direct operate");
    unlock(state);
    return ok;
}

// the outstation application leaves support_assign_class unset, so the request is refused
static bool assign_class_is_refused(dnp3_master_channel_t *channel, dnp3_association_id_t association, state_t *state)
{
    dnp3_empty_response_callback_t callback = {
        .on_complete = &on_assign_complete,
        .on_failure = &on_assign_failure,
        .ctx = state,
    };
    dnp3_request_t *request = dnp3_request_create();
    // binary input events to class 1
    dnp3_request_add_all_objects(request, DNP3_VARIATION_GROUP60_VAR2);
    dnp3_request_add_all_objects(request, DNP3_VARIATION_GROUP1_VAR0);
    dnp3_param_error_t err =
        dnp3_master_channel_send_and_expect_empty_response(channel, association, DNP3_FUNCTION_CODE_ASSIGN_CLASS, request, callback);
    dnp3_request_destroy(request);
    if (!check_param(err, "start the assign class") || !wait_for(state, &assign_done, "the assign class")) {
        return false;
    }

    lock(state);
    bool ok = check(state->assign_result == RESULT_FAILURE && state->assign_error == DNP3_EMPTY_RESPONSE_ERROR_IIN_ERROR,
                    "the assign class is refused with an IIN error");
    unlock(state);
    return ok;
}

static void define_invalid_location(dnp3_database_t *database, void *ctx)
{
    dnp3_attr_def_error_t *result = (dnp3_attr_def_error_t *)ctx;
    *result = dnp3_database_define_string_attr(database, 0, false, DNP3_ATTRIBUTE_VARIATIONS_USER_ASSIGNED_LOCATION, "Z\xFCrich");
}

// catches a string that isn't UTF-8 altered instead of refused, here one in Latin-1
static bool invalid_utf8_is_refused(dnp3_outstation_t *outstation)
{
    dnp3_attr_def_error_t defined = DNP3_ATTR_DEF_ERROR_OK;
    dnp3_database_transaction_t transaction = {.execute = &define_invalid_location, .ctx = &defined};
    dnp3_outstation_transaction(outstation, transaction);

    dnp3_request_t *request = dnp3_request_create();
    dnp3_param_error_t added =
        dnp3_request_add_string_attribute(request, DNP3_ATTRIBUTE_VARIATIONS_USER_ASSIGNED_LOCATION, 0, "Z\xFCrich");
    dnp3_request_destroy(request);

    dnp3_endpoint_list_t *endpoints = NULL;
    dnp3_param_error_t created = dnp3_endpoint_list_create("z\xFCrich:20000", &endpoints);
    dnp3_endpoint_list_destroy(endpoints);
    endpoints = NULL;
    dnp3_endpoint_list_create(ENDPOINT, &endpoints);
    dnp3_param_error_t appended = dnp3_endpoint_list_add(endpoints, "z\xFCrich:20000");
    dnp3_endpoint_list_destroy(endpoints);

    return check(created == DNP3_PARAM_ERROR_STRING_NOT_UTF8, "an endpoint list isn't created from an endpoint that isn't UTF-8") &&
           check(appended == DNP3_PARAM_ERROR_STRING_NOT_UTF8, "an endpoint that isn't UTF-8 isn't added to a list") &&
           check(defined == DNP3_ATTR_DEF_ERROR_BAD_VALUE, "an attribute that isn't UTF-8 isn't defined") &&
           check(added == DNP3_PARAM_ERROR_STRING_NOT_UTF8, "an attribute that isn't UTF-8 isn't added to a request");
}

// catches an error type without its null error: the call would crash
static bool null_is_refused(void)
{
    dnp3_endpoint_list_t *endpoints = NULL;
    dnp3_param_error_t err = dnp3_endpoint_list_create(NULL, &endpoints);
    bool ok = check(err == DNP3_PARAM_ERROR_NULL_PARAMETER, "a null endpoint is refused");
    dnp3_endpoint_list_destroy(endpoints);
    return ok;
}

int main(void)
{
    state_t state = {.read_result = RESULT_PENDING, .command_result = RESULT_PENDING, .assign_result = RESULT_PENDING};
#ifdef _WIN32
    InitializeCriticalSection(&state.lock);
#else
    pthread_mutex_init(&state.lock, NULL);
#endif

    dnp3_runtime_t *runtime = NULL;
    dnp3_runtime_config_t runtime_config = dnp3_runtime_config_init();
    runtime_config.num_core_threads = 2;
    if (!check_param(dnp3_runtime_create(runtime_config, &runtime), "create the runtime")) {
        return 1;
    }

    dnp3_outstation_server_t *server = NULL;
    dnp3_outstation_channel_t *outstation_channel = NULL;
    dnp3_outstation_t *first = NULL;
    dnp3_outstation_t *second = NULL;
    dnp3_master_channel_t *channel = NULL;
    dnp3_association_id_t association;
    dnp3_association_id_t second_association;

    // the read of the second outstation catches a channel that serves only its first outstation,
    // or that answers it from the first one's database
    bool ok = start_outstations(runtime, &state, &server, &outstation_channel, &first, &second) &&
              start_master(runtime, &state, &channel, &association, &second_association) &&
              wait_for(&state, &is_connected, "the master to connect") && read_class0(channel, association, &state, &first_points) &&
              read_class0(channel, second_association, &state, &second_points) && direct_operate(channel, association, &state) &&
              assign_class_is_refused(channel, association, &state) && invalid_utf8_is_refused(first) &&
              null_is_refused();

    // the destroy functions accept NULL
    dnp3_master_channel_destroy(channel);
    dnp3_outstation_destroy(second);
    dnp3_outstation_destroy(first);
    dnp3_outstation_channel_destroy(outstation_channel);
    dnp3_outstation_server_destroy(server);
    dnp3_runtime_destroy(runtime);

#ifdef _WIN32
    DeleteCriticalSection(&state.lock);
#else
    pthread_mutex_destroy(&state.lock);
#endif

    printf(ok ? "smoke test passed\n" : "smoke test failed\n");
    return ok ? 0 : 1;
}
