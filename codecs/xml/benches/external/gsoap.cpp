// Generated XML bindings only. The gSOAP context is reused, its per-document
// allocations and the result are released inside each timed operation.
#include "soapH.h"
#include <chrono>
#include <iostream>
#include <spanstream>
#include <sstream>
#include <string_view>

// Use one name for the envelope URI. The default table aliases it to SOAP-ENV
// and emits extra schema declarations. Reserve the standard gSOAP slots.
SOAP_NMAC struct Namespace namespaces[] = {
    {"s", "http://www.w3.org/2003/05/soap-envelope", nullptr, nullptr},
    {"SOAP-ENC", nullptr, nullptr, nullptr},
    {"xsi", nullptr, nullptr, nullptr},
    {"xsd", nullptr, nullptr, nullptr},
    {"d", "urn:example:inventory:v1", nullptr, nullptr},
    {nullptr, nullptr, nullptr, nullptr},
};

static void clear_document(soap &ctx) {
    soap_destroy(&ctx);
    soap_end(&ctx);
}

// The generated soap_read_* helper passes a null root tag and can return at
// the first root. Require our root and the exact, suffix-free fixture length.
template<class T, class Get>
int decode(soap &ctx, std::string_view bytes, T &model, const char *tag, Get get) {
    std::ispanstream in(bytes);
    ctx.is = &in;
    bool ok = !soap_begin_recv(&ctx) && get(&ctx, &model, tag, nullptr) && !soap_end_recv(&ctx);
    ctx.is = nullptr;
    if (!ok)
        return 3;
    return soap_tell(&ctx) == bytes.size() ? 0 : 4;
}

template<class T, class Get, class Write>
int run(soap &ctx, const std::string &bytes, bool writing, int warmups, int samples,
        const char *tag, Get get, Write write) {
    using namespace std::chrono;
    T prepared;
    if (writing || !samples) {
        int status = decode(ctx, bytes, prepared, tag, get);
        if (status) {
            clear_document(ctx);
            return status;
        }
        // Fields are values (strings and vectors), independent of the context.
        clear_document(ctx);
    }
    auto encode = [&] {
        std::ostringstream output;
        ctx.os = &output;
        auto status = write(&ctx, &prepared);
        ctx.os = nullptr;
        if (status != SOAP_OK)
            throw std::runtime_error("gSOAP encode failed");
        clear_document(ctx);
        return std::move(output).str();
    };
    if (!samples) {
        std::cout << encode();
        return 0;
    }

    std::vector<long long> timings;
    timings.reserve(samples);
    for (int i = -warmups; i < samples; ++i) {
        auto start = steady_clock::now();
        if (writing) {
            if (encode().empty())
                throw std::runtime_error("empty gSOAP result");
        } else {
            T result;
            int status = decode(ctx, bytes, result, tag, get);
            clear_document(ctx);
            if (status)
                return status;
        }
        auto elapsed = duration_cast<nanoseconds>(steady_clock::now() - start);
        if (i >= 0)
            timings.push_back(elapsed.count());
    }
    for (auto ns : timings)
        std::cout << ns << '\n';
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 5)
        return 2;
    std::string_view mode(argv[1]);
    const auto warmups = std::stoi(argv[3]), samples = std::stoi(argv[4]);
    if (warmups < 0 || samples < 0)
        return 2;
    std::ios::sync_with_stdio(false);
    std::string bytes(std::stoul(argv[2]), '\0');
    if (!std::cin.read(bytes.data(), bytes.size()) || std::cin.peek() != EOF)
        return 2;
    soap ctx(SOAP_XML_STRICT | SOAP_XML_TREE | SOAP_C_UTFSTRING | SOAP_IO_BUFFER);
    ctx.prolog = nullptr;
    if (mode == "report-read" || mode == "report-write") {
        static const Namespace empty[] = {
            {"SOAP-ENV", nullptr, nullptr, nullptr},
            {"SOAP-ENC", nullptr, nullptr, nullptr},
            {"xsi", nullptr, nullptr, nullptr},
            {"xsd", nullptr, nullptr, nullptr},
            {nullptr, nullptr, nullptr, nullptr},
        };
        if (soap_set_namespaces(&ctx, empty))
            return 1;
        return run<Report>(ctx, bytes, mode == "report-write", warmups, samples,
                           "Report", soap_get_Report, soap_write_Report);
    }
    if (mode == "soap-read" || mode == "soap-write")
        return run<s__Envelope>(ctx, bytes, mode == "soap-write", warmups, samples,
                                "s:Envelope", soap_get_s__Envelope, soap_write_s__Envelope);
    return 2;
}
