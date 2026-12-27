// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#include "dnp3.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// DNP3 addresses
#define OUTSTATION_ADDRESS 1024
#define MASTER_ADDRESS 1

// default endpoints and serial port, the optional command line argument replaces them
#define TCP_ENDPOINT "127.0.0.1:20000"
#define TLS_ENDPOINT "127.0.0.1:20001"
#define UDP_LOCAL_ADDRESS "127.0.0.1"
#define UDP_LOCAL_PORT 20000
#define UDP_REMOTE_ENDPOINT "127.0.0.1:20001"
#define SERIAL_PORT "/dev/ttyS0"

// size of a buffer for the host of an endpoint
#define HOST_SIZE 256

// TLS files, relative to the repository root
#define TLS_DOMAIN "test.com"
#define CA_CHAIN_CA_CERT "./certs/ca_chain/ca_cert.pem"
#define CA_CHAIN_ENTITY_CERT "./certs/ca_chain/entity2_cert.pem"
#define CA_CHAIN_ENTITY_KEY "./certs/ca_chain/entity2_key.pem"
#define SELF_SIGNED_PEER_CERT "./certs/self_signed/entity1_cert.pem"
#define SELF_SIGNED_ENTITY_CERT "./certs/self_signed/entity2_cert.pem"
#define SELF_SIGNED_ENTITY_KEY "./certs/self_signed/entity2_key.pem"

// number of points of each type in the example's database
#define POINT_COUNT 10

// values the console commands toggle or increment
typedef struct console_state_t {
    bool binary_input;
    dnp3_double_bit_t double_bit_binary_input;
    bool binary_output_status;
    double analog_input;
    double analog_output_status;
} console_state_t;

// state of the OutstationApplication
typedef struct outstation_application_t {
    bool need_time;
} outstation_application_t;

int run_tcp_client(dnp3_runtime_t *runtime, const char *endpoint);
int run_udp(dnp3_runtime_t *runtime, const char *remote_endpoint);
int run_serial(dnp3_runtime_t *runtime, const char *port_path);
int run_tls_server(dnp3_runtime_t *runtime, const char *endpoint, dnp3_tls_server_config_t *tls_config);
int run_server(dnp3_runtime_t *runtime, const char *endpoint, dnp3_tls_server_config_t *tls_config);
dnp3_param_error_t start_server(dnp3_runtime_t *runtime, dnp3_outstation_server_builder_t *server_builder,
                                dnp3_tls_server_config_t *tls_config, dnp3_outstation_server_t **server);
dnp3_outstation_channel_builder_t *create_outstation_builder(dnp3_outstation_t **outstation);
void outstation_transaction_startup(dnp3_database_t *db, void *context);
int run_outstation(dnp3_outstation_channel_t *channel, dnp3_outstation_t *outstation);
void print_help(void);
dnp3_outstation_config_t *get_outstation_config(void);
dnp3_event_buffer_config_t get_event_buffer_config(void);
dnp3_tls_server_config_t *get_tls_ca_config(void);
dnp3_tls_server_config_t *get_tls_self_signed_config(void);
dnp3_logger_t get_logger(void);
dnp3_outstation_application_t get_outstation_application(void);
dnp3_connection_state_listener_t get_connection_state_listener(void);
dnp3_client_state_listener_t get_client_state_listener(void);
dnp3_port_state_listener_t get_port_state_listener(void);
void binary_input_transaction(dnp3_database_t *db, void *context);
void double_bit_binary_input_transaction(dnp3_database_t *db, void *context);
void binary_output_status_transaction(dnp3_database_t *db, void *context);
void counter_transaction(dnp3_database_t *db, void *context);
void frozen_counter_transaction(dnp3_database_t *db, void *context);
void analog_input_transaction(dnp3_database_t *db, void *context);
void analog_input_flags_transaction(dnp3_database_t *db, void *context);
void analog_output_status_transaction(dnp3_database_t *db, void *context);
void octet_string_transaction(dnp3_database_t *db, void *context);
void run_transaction(dnp3_outstation_t *outstation, void (*execute)(dnp3_database_t *, void *), void *context);
dnp3_timestamp_t now(void);
uint64_t now_ms(void);
bool read_line(char *line, size_t size);
bool split_endpoint(const char *endpoint, char *host, size_t host_size, uint16_t *port);
void print_usage(void);

int main(int argc, char *argv[])
{
    if (argc < 2 || argc > 3) {
        print_usage();
        return EXIT_FAILURE;
    }
    const char *transport = argv[1];
    // replaces the endpoint, the UDP remote endpoint or the serial port
    const char *argument = (argc == 3) ? argv[2] : NULL;

    // initialize logging with the default configuration
    dnp3_configure_logging(dnp3_logging_config_init(), get_logger());

    dnp3_runtime_t *runtime = NULL;
    dnp3_runtime_config_t runtime_config = dnp3_runtime_config_init();
    runtime_config.num_core_threads = 4;
    dnp3_param_error_t err = dnp3_runtime_create(runtime_config, &runtime);
    if (err) {
        printf("unable to create runtime: %s\n", dnp3_param_error_to_string(err));
        return EXIT_FAILURE;
    }

    int ret = EXIT_FAILURE;
    if (strcmp(transport, "tcp-server") == 0) {
        ret = run_server(runtime, argument ? argument : TCP_ENDPOINT, NULL);
    }
    else if (strcmp(transport, "tcp-client") == 0) {
        ret = run_tcp_client(runtime, argument ? argument : TCP_ENDPOINT);
    }
    else if (strcmp(transport, "udp") == 0) {
        ret = run_udp(runtime, argument ? argument : UDP_REMOTE_ENDPOINT);
    }
    else if (strcmp(transport, "serial") == 0) {
        ret = run_serial(runtime, argument ? argument : SERIAL_PORT);
    }
    else if (strcmp(transport, "tls-ca") == 0) {
        ret = run_tls_server(runtime, argument ? argument : TLS_ENDPOINT, get_tls_ca_config());
    }
    else if (strcmp(transport, "tls-self-signed") == 0) {
        ret = run_tls_server(runtime, argument ? argument : TLS_ENDPOINT, get_tls_self_signed_config());
    }
    else {
        print_usage();
    }

    // shut down everything still running on the runtime
    dnp3_runtime_destroy(runtime);
    return ret;
}

int run_tcp_client(dnp3_runtime_t *runtime, const char *endpoint)
{
    char host[HOST_SIZE];
    uint16_t port = 0;
    if (!split_endpoint(endpoint, host, sizeof(host), &port)) {
        return EXIT_FAILURE;
    }

    printf("Starting TCP client to %s\n", endpoint);
    // ANCHOR: create_tcp_client
    dnp3_outstation_t *outstation = NULL;
    dnp3_outstation_channel_builder_t *builder = create_outstation_builder(&outstation);
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_endpoint_list_t *endpoints = NULL;
    dnp3_tcp_client_config_t *client = NULL;
    dnp3_param_error_t err = dnp3_endpoint_list_create(host, port, &endpoints);
    if (!err) {
        err = dnp3_tcp_client_config_create(endpoints, &client);
    }
    if (!err) {
        err = dnp3_outstation_channel_create_tcp_client(runtime, client, builder, get_client_state_listener(), &channel);
    }
    // creating the channel copied the client and used up the builder, so all three can be freed
    dnp3_tcp_client_config_destroy(client);
    dnp3_endpoint_list_destroy(endpoints);
    dnp3_outstation_channel_builder_destroy(builder);
    // ANCHOR_END: create_tcp_client

    int ret = EXIT_FAILURE;
    if (err) {
        printf("unable to create TCP client: %s\n", dnp3_param_error_to_string(err));
    }
    else {
        ret = run_outstation(channel, outstation);
    }
    // the channel stops once both are destroyed
    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    return ret;
}

int run_udp(dnp3_runtime_t *runtime, const char *remote_endpoint)
{
    char host[HOST_SIZE];
    uint16_t port = 0;
    if (!split_endpoint(remote_endpoint, host, sizeof(host), &port)) {
        return EXIT_FAILURE;
    }

    printf("Starting UDP transport from %s:%d to %s\n", UDP_LOCAL_ADDRESS, UDP_LOCAL_PORT, remote_endpoint);
    // ANCHOR: create_udp
    dnp3_outstation_t *outstation = NULL;
    dnp3_outstation_channel_builder_t *builder = create_outstation_builder(&outstation);
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_outstation_udp_config_t *udp = NULL;
    dnp3_param_error_t err = dnp3_outstation_udp_config_create(UDP_LOCAL_ADDRESS, UDP_LOCAL_PORT, host, port, &udp);
    if (!err) {
        err = dnp3_outstation_channel_create_udp(runtime, udp, builder, &channel);
    }
    // creating the channel copied the socket and used up the builder, so both can be freed
    dnp3_outstation_udp_config_destroy(udp);
    dnp3_outstation_channel_builder_destroy(builder);
    // ANCHOR_END: create_udp

    int ret = EXIT_FAILURE;
    if (err) {
        printf("unable to create UDP outstation: %s\n", dnp3_param_error_to_string(err));
    }
    else {
        ret = run_outstation(channel, outstation);
    }
    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    return ret;
}

int run_serial(dnp3_runtime_t *runtime, const char *port_path)
{
    printf("Starting serial transport on %s\n", port_path);
    // ANCHOR: create_serial_server
    dnp3_outstation_t *outstation = NULL;
    dnp3_outstation_channel_builder_t *builder = create_outstation_builder(&outstation);
    dnp3_outstation_channel_t *channel = NULL;
    dnp3_serial_port_config_t *port = NULL;
    // 9600 8N1, no flow control
    dnp3_param_error_t err = dnp3_serial_port_config_create(port_path, dnp3_serial_settings_init(), &port);
    if (!err) {
        err = dnp3_outstation_channel_create_serial(runtime, port, builder, get_port_state_listener(), &channel);
    }
    dnp3_serial_port_config_destroy(port);
    dnp3_outstation_channel_builder_destroy(builder);
    // ANCHOR_END: create_serial_server

    int ret = EXIT_FAILURE;
    if (err) {
        printf("unable to create serial outstation: %s\n", dnp3_param_error_to_string(err));
    }
    else {
        ret = run_outstation(channel, outstation);
    }
    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    return ret;
}

// run a TLS server, then destroy its configuration
int run_tls_server(dnp3_runtime_t *runtime, const char *endpoint, dnp3_tls_server_config_t *tls_config)
{
    if (!tls_config) {
        // the function that creates it printed the error
        return EXIT_FAILURE;
    }
    int ret = run_server(runtime, endpoint, tls_config);
    dnp3_tls_server_config_destroy(tls_config);
    return ret;
}

// run a TLS server, or a TCP server if `tls_config` is NULL
int run_server(dnp3_runtime_t *runtime, const char *endpoint, dnp3_tls_server_config_t *tls_config)
{
    char host[HOST_SIZE];
    uint16_t port = 0;
    if (!split_endpoint(endpoint, host, sizeof(host), &port)) {
        return EXIT_FAILURE;
    }

    printf("Starting %s server on %s\n", tls_config ? "TLS" : "TCP", endpoint);
    // ANCHOR: create_tcp_server
    dnp3_outstation_server_builder_t *server_builder = NULL;
    dnp3_tcp_server_config_t *tcp = NULL;
    dnp3_param_error_t err = dnp3_tcp_server_config_create(host, port, &tcp);
    if (!err) {
        err = dnp3_outstation_server_builder_create(tcp, DNP3_LINK_ERROR_MODE_CLOSE, &server_builder);
    }
    // the server's builder copied the settings, so they can be freed
    dnp3_tcp_server_config_destroy(tcp);
    // ANCHOR_END: create_tcp_server

    if (err) {
        printf("unable to create the server's builder: %s\n", dnp3_param_error_to_string(err));
        return EXIT_FAILURE;
    }

    dnp3_outstation_t *outstation = NULL;
    // ANCHOR: tcp_server_add_outstation
    dnp3_outstation_channel_builder_t *builder = create_outstation_builder(&outstation);
    dnp3_address_filter_t *address_filter = dnp3_address_filter_any();
    dnp3_outstation_channel_t *channel = NULL;
    err = dnp3_outstation_server_builder_add_channel(
        server_builder,
        builder,
        address_filter,
        get_connection_state_listener(),
        &channel
    );
    dnp3_address_filter_destroy(address_filter);
    dnp3_outstation_channel_builder_destroy(builder);
    // ANCHOR_END: tcp_server_add_outstation

    dnp3_outstation_server_t *server = NULL;
    if (!err) {
        err = start_server(runtime, server_builder, tls_config, &server);
    }
    dnp3_outstation_server_builder_destroy(server_builder);

    int ret = EXIT_FAILURE;
    if (err) {
        printf("unable to add the channel or start the server: %s\n", dnp3_param_error_to_string(err));
    }
    else {
        ret = run_outstation(channel, outstation);
    }
    // destroying the server stops it and its channel
    dnp3_outstation_server_destroy(server);
    dnp3_outstation_channel_destroy(channel);
    dnp3_outstation_destroy(outstation);
    return ret;
}

dnp3_param_error_t start_server(dnp3_runtime_t *runtime, dnp3_outstation_server_builder_t *server_builder,
                                dnp3_tls_server_config_t *tls_config, dnp3_outstation_server_t **server)
{
    if (tls_config) {
        // ANCHOR: create_tls_server
        dnp3_param_error_t err = dnp3_outstation_server_start_tls(runtime, server_builder, tls_config, server);
        // ANCHOR_END: create_tls_server
        return err;
    }
    // ANCHOR: tcp_server_bind
    dnp3_param_error_t err = dnp3_outstation_server_start_tcp(runtime, server_builder, server);
    // ANCHOR_END: tcp_server_bind
    return err;
}

// the builder of the example's channel and its one outstation, whose handle it writes to
// `outstation`; the caller destroys both
dnp3_outstation_channel_builder_t *create_outstation_builder(dnp3_outstation_t **outstation)
{
    // ANCHOR: outstation_builder
    dnp3_outstation_channel_builder_t *builder = dnp3_outstation_channel_builder_create();
    // override the default application decoding level of the channel
    dnp3_decode_level_t level = dnp3_decode_level_init();
    level.application = DNP3_APP_DECODE_LEVEL_OBJECT_VALUES;
    dnp3_outstation_channel_builder_set_decode_level(builder, level);

    dnp3_outstation_config_t *config = get_outstation_config();
    dnp3_database_config_t *database = dnp3_database_config_create(get_event_buffer_config());
    // fails only if the channel already has an outstation with this address
    dnp3_outstation_channel_builder_add_outstation(
        builder,
        config,
        database,
        get_outstation_application(),
        outstation
    );
    // the builder copied both configurations
    dnp3_database_config_destroy(database);
    dnp3_outstation_config_destroy(config);
    // ANCHOR_END: outstation_builder

    // ANCHOR: database_init
    // add the points before the channel is enabled
    dnp3_database_transaction_t startup_transaction = {
        .execute = &outstation_transaction_startup,
        .on_destroy = NULL,
        .ctx = NULL,
    };
    dnp3_outstation_transaction(*outstation, startup_transaction);
    // ANCHOR_END: database_init
    return builder;
}

// ANCHOR: database_init_transaction
void outstation_transaction_startup(dnp3_database_t *db, void *context)
{
    // initialize POINT_COUNT points of each type
    for (uint16_t i = 0; i < POINT_COUNT; ++i) {
        // you can explicitly specify the configuration for each point ...
        dnp3_database_add_binary_input(db, i, DNP3_EVENT_CLASS_CLASS1,
            dnp3_binary_input_config_create(DNP3_STATIC_BINARY_INPUT_VARIATION_GROUP1_VAR1, DNP3_EVENT_BINARY_INPUT_VARIATION_GROUP2_VAR2)
        );
        // ... or just use the defaults
        dnp3_database_add_double_bit_binary_input(db, i, DNP3_EVENT_CLASS_CLASS1, dnp3_double_bit_binary_input_config_init());
        dnp3_database_add_binary_output_status(db, i, DNP3_EVENT_CLASS_CLASS1, dnp3_binary_output_status_config_init());
        dnp3_database_add_counter(db, i, DNP3_EVENT_CLASS_CLASS1, dnp3_counter_config_init());
        dnp3_database_add_frozen_counter(db, i, DNP3_EVENT_CLASS_CLASS1, dnp3_frozen_counter_config_init());
        dnp3_database_add_analog_input(db, i, DNP3_EVENT_CLASS_CLASS1,
            dnp3_analog_input_config_create(DNP3_STATIC_ANALOG_INPUT_VARIATION_GROUP30_VAR1, DNP3_EVENT_ANALOG_INPUT_VARIATION_GROUP32_VAR1, 0.0)
        );
        dnp3_database_add_analog_output_status(db, i, DNP3_EVENT_CLASS_CLASS1, dnp3_analog_output_status_config_init());
        dnp3_database_add_octet_string(db, i, DNP3_EVENT_CLASS_CLASS1);
    }

    // define device attributes made available to the master
    dnp3_database_define_string_attr(db, 0, false, DNP3_ATTRIBUTE_VARIATIONS_DEVICE_MANUFACTURERS_NAME, "Step Function I/O");
    dnp3_database_define_string_attr(db, 0, true, DNP3_ATTRIBUTE_VARIATIONS_USER_ASSIGNED_LOCATION, "Bend, OR");
}
// ANCHOR_END: database_init_transaction

// run the same console loop regardless of the connection type
int run_outstation(dnp3_outstation_channel_t *channel, dnp3_outstation_t *outstation)
{
    console_state_t state = {
        .binary_input = false,
        .double_bit_binary_input = DNP3_DOUBLE_BIT_DETERMINED_OFF,
        .binary_output_status = false,
        .analog_input = 0.0,
        .analog_output_status = 0.0,
    };

    // a channel starts disabled, whatever it runs on: let it communicate
    dnp3_outstation_channel_enable(channel);

    print_help();

    // exit on "x" or at the end of input
    char line[64];
    while (read_line(line, sizeof(line))) {
        if (strcmp(line, "x") == 0) {
            return EXIT_SUCCESS;
        }
        else if (strcmp(line, "help") == 0) {
            print_help();
        }
        else if (strcmp(line, "enable") == 0) {
            dnp3_outstation_channel_enable(channel);
        }
        else if (strcmp(line, "disable") == 0) {
            dnp3_outstation_channel_disable(channel);
        }
        else if (strcmp(line, "bi") == 0) {
            run_transaction(outstation, &binary_input_transaction, &state);
        }
        else if (strcmp(line, "dbbi") == 0) {
            run_transaction(outstation, &double_bit_binary_input_transaction, &state);
        }
        else if (strcmp(line, "bos") == 0) {
            run_transaction(outstation, &binary_output_status_transaction, &state);
        }
        else if (strcmp(line, "co") == 0) {
            run_transaction(outstation, &counter_transaction, NULL);
        }
        else if (strcmp(line, "fco") == 0) {
            run_transaction(outstation, &frozen_counter_transaction, NULL);
        }
        else if (strcmp(line, "ai") == 0) {
            run_transaction(outstation, &analog_input_transaction, &state);
        }
        else if (strcmp(line, "aif") == 0) {
            run_transaction(outstation, &analog_input_flags_transaction, NULL);
        }
        else if (strcmp(line, "aos") == 0) {
            run_transaction(outstation, &analog_output_status_transaction, &state);
        }
        else if (strcmp(line, "os") == 0) {
            run_transaction(outstation, &octet_string_transaction, NULL);
        }
        else {
            printf("unknown command: %s\n", line);
        }
    }
    return EXIT_SUCCESS;
}

void print_help(void)
{
    printf("Commands (each updates the point at index 7):\n");
    printf("  help - print this list\n");
    printf("  x - exit\n");
    printf("  enable - enable the channel\n");
    printf("  disable - disable the channel\n");
    printf("  bi - toggle binary input\n");
    printf("  dbbi - toggle double bit binary input\n");
    printf("  bos - toggle binary output status\n");
    printf("  co - increment counter\n");
    printf("  fco - increment frozen counter\n");
    printf("  ai - increment analog input\n");
    printf("  aif - set analog input flag to COMM_LOST\n");
    printf("  aos - increment analog output status\n");
    printf("  os - set octet string to 'Hello'\n");
}

// the caller destroys the returned configuration
dnp3_outstation_config_t *get_outstation_config(void)
{
    // ANCHOR: outstation_config
    dnp3_outstation_config_t *config = NULL;
    // fails only for reserved addresses
    dnp3_outstation_config_create(
        // outstation address
        OUTSTATION_ADDRESS,
        // master address
        MASTER_ADDRESS,
        &config
    );
    // unsolicited responses are off by default
    dnp3_outstation_config_set_support_unsolicited(config, true);
    // ANCHOR_END: outstation_config
    return config;
}

// ANCHOR: event_buffer_config
dnp3_event_buffer_config_t get_event_buffer_config(void)
{
    return dnp3_event_buffer_config_init(50, // class 1
                                         20, // class 2
                                         10  // class 3
    );
}
// ANCHOR_END: event_buffer_config

dnp3_tls_server_config_t *get_tls_ca_config(void)
{
    // ANCHOR: tls_ca_chain_config
    dnp3_tls_identity_files_t identity = dnp3_tls_identity_files_init(CA_CHAIN_ENTITY_CERT, CA_CHAIN_ENTITY_KEY);
    dnp3_tls_server_config_t *tls_config = NULL;
    dnp3_param_error_t err = dnp3_tls_server_config_trust_ca(
        TLS_DOMAIN,
        CA_CHAIN_CA_CERT,
        identity,
        DNP3_MIN_TLS_VERSION_V12,
        &tls_config
    );
    // ANCHOR_END: tls_ca_chain_config

    if (err) {
        printf("unable to create TLS configuration: %s\n", dnp3_param_error_to_string(err));
    }
    return tls_config;
}

dnp3_tls_server_config_t *get_tls_self_signed_config(void)
{
    // ANCHOR: tls_self_signed_config
    dnp3_tls_identity_files_t identity = dnp3_tls_identity_files_init(SELF_SIGNED_ENTITY_CERT, SELF_SIGNED_ENTITY_KEY);
    dnp3_tls_server_config_t *tls_config = NULL;
    dnp3_param_error_t err = dnp3_tls_server_config_pin_certificate(
        SELF_SIGNED_PEER_CERT,
        identity,
        DNP3_MIN_TLS_VERSION_V12,
        &tls_config
    );
    // ANCHOR_END: tls_self_signed_config

    if (err) {
        printf("unable to create TLS configuration: %s\n", dnp3_param_error_to_string(err));
    }
    return tls_config;
}

// Logger interface
void on_log_message(dnp3_log_level_t level, const char *msg, void *context) { printf("%s", msg); }

dnp3_logger_t get_logger(void)
{
    return (dnp3_logger_t){
        .on_message = &on_log_message,
        .on_destroy = NULL,
        .ctx = NULL,
    };
}

// ANCHOR: time_sync
dnp3_application_iin_t get_application_iin(void *context)
{
    dnp3_application_iin_t iin = dnp3_application_iin_init();
    iin.need_time = ((outstation_application_t *)context)->need_time;
    return iin;
}

// the system time, which a READ of the time reports; a device without a clock returns dnp3_utc_timestamp_invalid()
dnp3_utc_timestamp_t get_current_time(void *context) { return dnp3_utc_timestamp_valid(now_ms()); }

dnp3_write_time_result_t write_absolute_time(uint64_t time, void *context)
{
    // a real device sets its clock here, and sets need_time again when its clock drifts
    printf("write absolute time: %" PRIu64 "\n", time);
    ((outstation_application_t *)context)->need_time = false;
    return DNP3_WRITE_TIME_RESULT_OK;
}
// ANCHOR_END: time_sync

// ANCHOR: freeze
typedef struct freeze_request_t {
    uint16_t start;
    uint16_t stop;
    bool clear;
} freeze_request_t;

void freeze_transaction(dnp3_database_t *db, void *context)
{
    freeze_request_t *request = (freeze_request_t *)context;
    for (uint32_t index = request->start; index <= request->stop; ++index) {
        dnp3_counter_t counter;
        if (dnp3_database_get_counter(db, (uint16_t)index, &counter) == DNP3_PARAM_ERROR_OK) {
            dnp3_timestamp_t time = now();
            dnp3_frozen_counter_t frozen = dnp3_frozen_counter_init(counter.index, counter.value, counter.flags, time);
            dnp3_database_update_frozen_counter(db, frozen, dnp3_update_options_detect_event());
            if (request->clear) {
                dnp3_counter_t cleared = dnp3_counter_init(counter.index, 0, counter.flags, time);
                dnp3_database_update_counter(db, cleared, dnp3_update_options_detect_event());
            }
        }
    }
}

// freezing at a time and interval isn't supported: those callbacks keep their default
dnp3_freeze_result_t freeze_counters(uint16_t start, uint16_t stop, dnp3_freeze_type_t freeze_type, dnp3_database_handle_t *database)
{
    freeze_request_t request = {
        .start = start,
        .stop = (stop < POINT_COUNT - 1) ? stop : POINT_COUNT - 1,
        .clear = freeze_type == DNP3_FREEZE_TYPE_FREEZE_AND_CLEAR,
    };
    printf("freeze counters %u to %u (clear: %s)\n", request.start, request.stop, request.clear ? "true" : "false");
    dnp3_database_transaction_t transaction = {
        .execute = &freeze_transaction,
        .on_destroy = NULL,
        .ctx = &request,
    };
    dnp3_database_handle_transaction(database, transaction);
    return DNP3_FREEZE_RESULT_OK;
}

dnp3_freeze_result_t freeze_counters_all(dnp3_freeze_type_t freeze_type, dnp3_database_handle_t *database, void *context)
{
    return freeze_counters(0, POINT_COUNT - 1, freeze_type, database);
}

dnp3_freeze_result_t freeze_counters_range(uint16_t start, uint16_t stop, dnp3_freeze_type_t freeze_type, dnp3_database_handle_t *database, void *context)
{
    return freeze_counters(start, stop, freeze_type, database);
}
// ANCHOR_END: freeze

// ANCHOR: save_changes
bool support_write_analog_dead_bands(void *context) { return true; }

void begin_write_analog_dead_bands(void *context) { printf("begin writing analog dead-bands\n"); }

void write_analog_dead_band(uint16_t index, double dead_band, void *context)
{
    printf("change analog dead-band %u to %.15g\n", index, dead_band);
}

void end_write_analog_dead_bands(void *context) { printf("end writing analog dead-bands: save them here\n"); }

bool support_assign_class(void *context) { return true; }

void begin_assign_class(void *context) { printf("begin assigning classes\n"); }

void assign_class_all(dnp3_point_type_t point_type, dnp3_event_class_t point_class, void *context)
{
    printf("assign class %s to all %s points\n", dnp3_event_class_to_string(point_class), dnp3_point_type_to_string(point_type));
}

void assign_class_range(dnp3_point_type_t point_type, uint16_t start, uint16_t stop, dnp3_event_class_t point_class, void *context)
{
    printf("assign class %s to %s points %u to %u\n", dnp3_event_class_to_string(point_class), dnp3_point_type_to_string(point_type), start,
           stop);
}

void end_assign_class(void *context) { printf("end assigning classes: save them here\n"); }

bool write_string_attr(uint8_t set, uint8_t variation, dnp3_string_attr_t attr, const char *value, void *context)
{
    printf("write device attribute: %s set=%u variation=%u value=%s\n", dnp3_string_attr_to_string(attr), set, variation, value);
    // accept the value: a device would check it and save it here
    return true;
}
// ANCHOR_END: save_changes

// controls
// ANCHOR: control_handler
void update_binary_output_status_from_control(dnp3_database_t *database, void *context)
{
    dnp3_binary_output_status_t value = *(dnp3_binary_output_status_t *)context;
    dnp3_database_update_binary_output_status(database, value, dnp3_update_options_detect_event());
}

void update_analog_output_status_from_control(dnp3_database_t *database, void *context)
{
    dnp3_analog_output_status_t value = *(dnp3_analog_output_status_t *)context;
    dnp3_database_update_analog_output_status(database, value, dnp3_update_options_detect_event());
}
dnp3_command_status_t select_analog_output(uint16_t index)
{
    return (index < POINT_COUNT) ? DNP3_COMMAND_STATUS_SUCCESS : DNP3_COMMAND_STATUS_NOT_SUPPORTED;
}

dnp3_command_status_t operate_analog_output(double value, uint16_t index, dnp3_database_handle_t *database)
{
    if (index < POINT_COUNT) {
        dnp3_analog_output_status_t ao = dnp3_analog_output_status_init(index, value, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
        dnp3_database_transaction_t transaction = {
            .execute = &update_analog_output_status_from_control,
            .on_destroy = NULL,
            .ctx = &ao,
        };
        dnp3_database_handle_transaction(database, transaction);
        return DNP3_COMMAND_STATUS_SUCCESS;
    }
    else {
        return DNP3_COMMAND_STATUS_NOT_SUPPORTED;
    }
}

dnp3_command_status_t select_g12v1(dnp3_group12_var1_t control, uint16_t index, dnp3_database_handle_t *database, void *context)
{
    if (index < POINT_COUNT && (control.code.op_type == DNP3_OP_TYPE_LATCH_ON || control.code.op_type == DNP3_OP_TYPE_LATCH_OFF)) {
        return DNP3_COMMAND_STATUS_SUCCESS;
    }
    else {
        return DNP3_COMMAND_STATUS_NOT_SUPPORTED;
    }
}

dnp3_command_status_t operate_g12v1(dnp3_group12_var1_t control, uint16_t index, dnp3_operate_type_t op_type, dnp3_database_handle_t *database, void *context)
{
    printf("operate %s on binary output %u via %s\n", dnp3_op_type_to_string(control.code.op_type), index, dnp3_operate_type_to_string(op_type));
    if (index < POINT_COUNT && (control.code.op_type == DNP3_OP_TYPE_LATCH_ON || control.code.op_type == DNP3_OP_TYPE_LATCH_OFF)) {
        bool status = (control.code.op_type == DNP3_OP_TYPE_LATCH_ON);
        dnp3_binary_output_status_t bo = dnp3_binary_output_status_init(index, status, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
        dnp3_database_transaction_t transaction = {
            .execute = &update_binary_output_status_from_control,
            .on_destroy = NULL,
            .ctx = &bo,
        };
        dnp3_database_handle_transaction(database, transaction);
        return DNP3_COMMAND_STATUS_SUCCESS;
    }
    else {
        return DNP3_COMMAND_STATUS_NOT_SUPPORTED;
    }
}

dnp3_command_status_t select_g41v1(int32_t value, uint16_t index, dnp3_database_handle_t *database, void *context)
{
    return select_analog_output(index);
}

dnp3_command_status_t operate_g41v1(int32_t value, uint16_t index, dnp3_operate_type_t op_type, dnp3_database_handle_t *database, void *context)
{
    return operate_analog_output((double)value, index, database);
}

dnp3_command_status_t select_g41v2(int16_t value, uint16_t index, dnp3_database_handle_t *database, void *context)
{
    return select_analog_output(index);
}

dnp3_command_status_t operate_g41v2(int16_t value, uint16_t index, dnp3_operate_type_t op_type, dnp3_database_handle_t *database, void *context)
{
    return operate_analog_output((double)value, index, database);
}

dnp3_command_status_t select_g41v3(float value, uint16_t index, dnp3_database_handle_t *database, void *context)
{
    return select_analog_output(index);
}

dnp3_command_status_t operate_g41v3(float value, uint16_t index, dnp3_operate_type_t op_type, dnp3_database_handle_t *database, void *context)
{
    return operate_analog_output((double)value, index, database);
}

dnp3_command_status_t select_g41v4(double value, uint16_t index, dnp3_database_handle_t *database, void *context)
{
    return select_analog_output(index);
}

dnp3_command_status_t operate_g41v4(double value, uint16_t index, dnp3_operate_type_t op_type, dnp3_database_handle_t *database, void *context)
{
    return operate_analog_output(value, index, database);
}
// ANCHOR_END: control_handler

// the OutstationApplication: callbacks left NULL keep their default behavior
dnp3_outstation_application_t get_outstation_application(void)
{
    outstation_application_t *application = malloc(sizeof(outstation_application_t));
    if (application == NULL) {
        printf("unable to allocate the outstation application\n");
        exit(EXIT_FAILURE);
    }
    // ask the master for the time as soon as it connects
    application->need_time = true;

    return (dnp3_outstation_application_t){
        .get_application_iin = &get_application_iin,
        .write_absolute_time = &write_absolute_time,
        .get_current_time = &get_current_time,
        .freeze_counters_all = &freeze_counters_all,
        .freeze_counters_range = &freeze_counters_range,
        .support_write_analog_dead_bands = &support_write_analog_dead_bands,
        .begin_write_analog_dead_bands = &begin_write_analog_dead_bands,
        .write_analog_dead_band = &write_analog_dead_band,
        .end_write_analog_dead_bands = &end_write_analog_dead_bands,
        .support_assign_class = &support_assign_class,
        .begin_assign_class = &begin_assign_class,
        .assign_class_all = &assign_class_all,
        .assign_class_range = &assign_class_range,
        .end_assign_class = &end_assign_class,
        .write_string_attr = &write_string_attr,
        // ANCHOR: control_registration
        .select_g12v1 = &select_g12v1,
        .operate_g12v1 = &operate_g12v1,
        .select_g41v1 = &select_g41v1,
        .operate_g41v1 = &operate_g41v1,
        .select_g41v2 = &select_g41v2,
        .operate_g41v2 = &operate_g41v2,
        .select_g41v3 = &select_g41v3,
        .operate_g41v3 = &operate_g41v3,
        .select_g41v4 = &select_g41v4,
        .operate_g41v4 = &operate_g41v4,
        // ANCHOR_END: control_registration
        .on_destroy = &free,
        .ctx = application,
    };
}

// listeners that print each state change of a connection, client or serial port
void on_connection_state_change(dnp3_connection_state_t state, void *context)
{
    printf("connection state: %s\n", dnp3_connection_state_to_string(state));
}

void on_client_state_change(dnp3_client_state_t state, void *context) { printf("client state: %s\n", dnp3_client_state_to_string(state)); }

void on_port_state_change(dnp3_port_state_t state, void *context) { printf("port state: %s\n", dnp3_port_state_to_string(state)); }

dnp3_connection_state_listener_t get_connection_state_listener(void)
{
    return (dnp3_connection_state_listener_t){
        .on_change = &on_connection_state_change,
        .on_destroy = NULL,
        .ctx = NULL,
    };
}

dnp3_client_state_listener_t get_client_state_listener(void)
{
    return (dnp3_client_state_listener_t){
        .on_change = &on_client_state_change,
        .on_destroy = NULL,
        .ctx = NULL,
    };
}

dnp3_port_state_listener_t get_port_state_listener(void)
{
    return (dnp3_port_state_listener_t){
        .on_change = &on_port_state_change,
        .on_destroy = NULL,
        .ctx = NULL,
    };
}

// transactions run by the console commands
void binary_input_transaction(dnp3_database_t *db, void *context)
{
    console_state_t *state = (console_state_t *)context;
    state->binary_input = !state->binary_input;
    dnp3_binary_input_t value = dnp3_binary_input_init(7, state->binary_input, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_binary_input(db, value, dnp3_update_options_detect_event());
}

void double_bit_binary_input_transaction(dnp3_database_t *db, void *context)
{
    console_state_t *state = (console_state_t *)context;
    state->double_bit_binary_input =
        (state->double_bit_binary_input == DNP3_DOUBLE_BIT_DETERMINED_OFF) ? DNP3_DOUBLE_BIT_DETERMINED_ON : DNP3_DOUBLE_BIT_DETERMINED_OFF;
    dnp3_double_bit_binary_input_t value =
        dnp3_double_bit_binary_input_init(7, state->double_bit_binary_input, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_double_bit_binary_input(db, value, dnp3_update_options_detect_event());
}

void binary_output_status_transaction(dnp3_database_t *db, void *context)
{
    console_state_t *state = (console_state_t *)context;
    state->binary_output_status = !state->binary_output_status;
    dnp3_binary_output_status_t value = dnp3_binary_output_status_init(7, state->binary_output_status, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_binary_output_status(db, value, dnp3_update_options_detect_event());
}

void counter_transaction(dnp3_database_t *db, void *context)
{
    // read the counter, which a freeze may have cleared
    dnp3_counter_t current = dnp3_counter_init(7, 0, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_get_counter(db, 7, &current);
    dnp3_counter_t value = dnp3_counter_init(7, current.value + 1, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_counter(db, value, dnp3_update_options_detect_event());
}

void frozen_counter_transaction(dnp3_database_t *db, void *context)
{
    // read the frozen counter, which a freeze may have changed
    dnp3_frozen_counter_t current = dnp3_frozen_counter_init(7, 0, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_get_frozen_counter(db, 7, &current);
    dnp3_frozen_counter_t value = dnp3_frozen_counter_init(7, current.value + 1, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_frozen_counter(db, value, dnp3_update_options_detect_event());
}

void analog_input_transaction(dnp3_database_t *db, void *context)
{
    console_state_t *state = (console_state_t *)context;
    state->analog_input += 1.0;
    dnp3_analog_input_t value = dnp3_analog_input_init(7, state->analog_input, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_analog_input(db, value, dnp3_update_options_detect_event());
}

void analog_input_flags_transaction(dnp3_database_t *db, void *context)
{
    dnp3_database_update_flags(db, 7, DNP3_UPDATE_FLAGS_TYPE_ANALOG_INPUT, dnp3_flags_init(DNP3_FLAG_COMM_LOST), now(),
                               dnp3_update_options_detect_event());
}

void analog_output_status_transaction(dnp3_database_t *db, void *context)
{
    console_state_t *state = (console_state_t *)context;
    state->analog_output_status += 1.0;
    dnp3_analog_output_status_t value = dnp3_analog_output_status_init(7, state->analog_output_status, dnp3_flags_init(DNP3_FLAG_ONLINE), now());
    dnp3_database_update_analog_output_status(db, value, dnp3_update_options_detect_event());
}

void octet_string_transaction(dnp3_database_t *db, void *context)
{
    const char *text = "Hello";
    dnp3_octet_string_value_t *octet_string = dnp3_octet_string_value_create();
    for (size_t i = 0; i < strlen(text); ++i) {
        dnp3_octet_string_value_add(octet_string, (uint8_t)text[i]);
    }
    dnp3_database_update_octet_string(db, 7, octet_string, dnp3_update_options_detect_event());
    dnp3_octet_string_value_destroy(octet_string);
}

void run_transaction(dnp3_outstation_t *outstation, void (*execute)(dnp3_database_t *, void *), void *context)
{
    dnp3_database_transaction_t transaction = {
        .execute = execute,
        .on_destroy = NULL,
        .ctx = context,
    };
    dnp3_outstation_transaction(outstation, transaction);
}

// current time in milliseconds since the UNIX epoch
dnp3_timestamp_t now(void)
{
    struct timespec ts;
    timespec_get(&ts, TIME_UTC);
    uint64_t milliseconds = (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
    return dnp3_timestamp_synchronized_timestamp(milliseconds);
}

// current time in milliseconds since the UNIX epoch
uint64_t now_ms(void)
{
    struct timespec ts;
    timespec_get(&ts, TIME_UTC);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}

// read one line without its line ending, returns false at the end of input
bool read_line(char *line, size_t size)
{
    if (fgets(line, (int)size, stdin) == NULL) {
        return false;
    }
    size_t length = strcspn(line, "\r\n");
    if (line[length] == '\0' && !feof(stdin)) {
        // the line didn't fit: discard the rest of it
        int c = getchar();
        while (c != '\n' && c != EOF) {
            c = getchar();
        }
    }
    line[length] = '\0';
    return true;
}

// split "host:port" at the last ':', since the bindings take the host and port separately, and an IPv6
// address without its brackets; a failure is printed
bool split_endpoint(const char *endpoint, char *host, size_t host_size, uint16_t *port)
{
    const char *colon = strrchr(endpoint, ':');
    if (!colon) {
        printf("invalid endpoint '%s', expected host:port\n", endpoint);
        return false;
    }

    char *end = NULL;
    unsigned long value = strtoul(colon + 1, &end, 10);
    if (end == colon + 1 || *end != '\0' || value > UINT16_MAX) {
        printf("invalid port in endpoint '%s'\n", endpoint);
        return false;
    }

    const char *start = endpoint;
    size_t length = (size_t)(colon - endpoint);
    if (length >= 2 && start[0] == '[' && start[length - 1] == ']') {
        start += 1;
        length -= 2;
    }
    if (length >= host_size) {
        printf("the host of endpoint '%s' is too long\n", endpoint);
        return false;
    }

    memcpy(host, start, length);
    host[length] = '\0';
    *port = (uint16_t)value;
    return true;
}

void print_usage(void)
{
    printf("usage: outstation_example <tcp-server|tcp-client|udp|serial|tls-ca|tls-self-signed> [endpoint|serial-port]\n");
}
