// Test the WSDL-generated request and response types over memory streams.
// No endpoint, socket or transport is needed to exercise the binding.
#include "soapH.h"
#include "InventorySoap12.nsmap"
#include <iostream>
#include <limits>
#include <string_view>

constexpr unsigned serial = std::numeric_limits<unsigned>::max();
constexpr auto model = "測定器 & Field 📡";

bool request(soap &ctx) {
    _d__Device device;
    device.id = 37;
    device.Model = model;
    device.SerialNumber = serial;
    device.Enabled = true;
    __d__RegisterDevice message;
    message.d__Device = &device;
    ctx.os = &std::cout;
    soap_set_version(&ctx, 2);
    return !soap_begin_send(&ctx) && !soap_envelope_begin_out(&ctx)
        && !soap_body_begin_out(&ctx)
        && !soap_put___d__RegisterDevice(&ctx, &message, "-d:RegisterDevice", "")
        && !soap_body_end_out(&ctx) && !soap_envelope_end_out(&ctx) && !soap_end_send(&ctx);
}

bool receive(soap &ctx, std::string_view mode) {
    ctx.is = &std::cin;
    __d__RegisterDeviceResponse reply;
    int status = soap_recv___d__RegisterDevice(&ctx, reply);
    if (ctx.version != 2) return false;
    if (mode == "fault") {
        if (status != SOAP_FAULT || !ctx.fault || !ctx.fault->SOAP_ENV__Code
            || !ctx.fault->SOAP_ENV__Reason) return false;
        auto code = ctx.fault->SOAP_ENV__Code->SOAP_ENV__Value;
        auto text = ctx.fault->SOAP_ENV__Reason->SOAP_ENV__Text;
        return code && std::string_view(code) == "SOAP-ENV:Receiver"
            && text && std::string_view(text) == "Offline";
    }
    auto device = reply.d__Device;
    return mode == "response" && status == SOAP_OK && device && device->id == 37
        && device->Model == model && device->SerialNumber == serial && device->Enabled;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    std::string_view mode(argv[1]);
    soap ctx(SOAP_XML_STRICT | SOAP_XML_TREE | SOAP_C_UTFSTRING | SOAP_IO_BUFFER);
    bool ok = mode == "request" ? request(ctx) : receive(ctx, mode);
    soap_destroy(&ctx);
    soap_end(&ctx);
    return ok ? 0 : 1;
}
