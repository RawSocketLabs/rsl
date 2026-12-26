#include <cassert>
#include <charconv>
#include <chrono>
#include <cstring>
#include <vector>
#include <iostream>
#include <string>
#include <string_view>
#include <expat.h>
#include <libxml/parser.h>
#include <libxml/xmlreader.h>
#include <pugixml.hpp>

struct Counts {
    uint64_t n = 0, sum = 0;
    void add(const char* start, const char* end) {
        uint64_t id = 0;
        auto res = std::from_chars(start, end, id);
        assert(res.ec == std::errc{} && res.ptr == end);
        ++n;
        sum += id;
    }
    void add(const char* v) { assert(v); add(v, v + std::strlen(v)); }
};

void XMLCALL start_expat(void* ctx, const XML_Char* name, const XML_Char** attrs) {
    if (std::strcmp(name, "Reading") != 0) return;
    for (auto a = attrs; *a; a += 2) {
        if (std::strcmp(*a, "id") == 0) {
            static_cast<Counts*>(ctx)->add(a[1]);
            return;
        }
    }
    std::abort();
}
Counts expat(const std::string& doc) {
    Counts c;
    auto p = XML_ParserCreateNS(nullptr, '|');
    assert(p);
    XML_SetUserData(p, &c);
    XML_SetStartElementHandler(p, start_expat);
    auto ok = XML_Parse(p, doc.data(), static_cast<int>(doc.size()), XML_TRUE);
    assert(ok == XML_STATUS_OK);
    XML_ParserFree(p);
    return c;
}
Counts pull(const std::string& doc) {
    Counts c;
    auto r = xmlReaderForMemory(doc.data(), static_cast<int>(doc.size()), nullptr, nullptr, XML_PARSE_NONET);
    assert(r);
    int code = 0;
    while ((code = xmlTextReaderRead(r)) == 1) {
        if (xmlTextReaderNodeType(r) == XML_READER_TYPE_ELEMENT &&
            xmlStrEqual(xmlTextReaderConstLocalName(r), BAD_CAST "Reading") &&
            !xmlTextReaderConstNamespaceUri(r)) {
            int found = xmlTextReaderMoveToAttribute(r, BAD_CAST "id");
            assert(found == 1);
            c.add(reinterpret_cast<const char*>(xmlTextReaderConstValue(r)));
        }
    }
    assert(code == 0);
    xmlFreeTextReader(r);
    return c;
}
void start_sax(void* ctx, const xmlChar* local, const xmlChar*, const xmlChar* uri,
               int, const xmlChar**, int n, int, const xmlChar** attrs) {
    if (uri || !xmlStrEqual(local, BAD_CAST "Reading")) return;
    for (int i = 0; i < n; ++i, attrs += 5) {
        if (!attrs[2] && xmlStrEqual(attrs[0], BAD_CAST "id")) {
            static_cast<Counts*>(ctx)->add(reinterpret_cast<const char*>(attrs[3]),
                                           reinterpret_cast<const char*>(attrs[4]));
            return;
        }
    }
    std::abort();
}
Counts sax(const std::string& doc) {
    Counts c;
    xmlSAXHandler callbacks{};
    callbacks.initialized = XML_SAX2_MAGIC;
    callbacks.startElementNs = start_sax;
    auto p = xmlCreatePushParserCtxt(&callbacks, &c, nullptr, 0, nullptr);
    assert(p);
    int result = xmlParseChunk(p, doc.data(), static_cast<int>(doc.size()), 1);
    assert(result == 0);
    xmlFreeParserCtxt(p);
    return c;
}
Counts libtree(const std::string& input, bool verify) {
    auto doc = xmlReadMemory(input.data(), static_cast<int>(input.size()), nullptr, nullptr, XML_PARSE_NONET);
    assert(doc);
    auto root = xmlDocGetRootElement(doc);
    assert(root && xmlStrEqual(root->name, BAD_CAST "Report"));
    Counts result_ids;
    if (verify) {
        for (auto e = xmlFirstElementChild(root); e; e = xmlNextElementSibling(e)) {
            assert(xmlStrEqual(e->name, BAD_CAST "Reading"));
            auto id = xmlGetProp(e, BAD_CAST "id");
            assert(id && std::to_string(result_ids.n) == reinterpret_cast<const char*>(id));
            auto sensor = xmlFirstElementChild(e);
            assert(sensor && xmlStrEqual(sensor->name, BAD_CAST "sensor"));
            auto value = xmlNodeGetContent(sensor);
            assert(value && "Lab & Hall " + std::to_string(result_ids.n) == reinterpret_cast<const char*>(value));
            xmlFree(value);
            result_ids.add(reinterpret_cast<const char*>(id));
            xmlFree(id);
        }
    }
    xmlFreeDoc(doc);
    return result_ids;
}
Counts pugitree(const std::string& input, bool verify) {
    pugi::xml_document doc;
    auto result = doc.load_buffer(input.data(), input.size(), pugi::parse_default, pugi::encoding_utf8);
    assert(result);
    auto root = doc.document_element();
    assert(root && std::string_view(root.name()) == "Report");
    Counts result_ids;
    if (verify) {
        for (auto e : root.children()) {
            assert(std::string_view(e.name()) == "Reading");
            assert(std::to_string(result_ids.n) == e.attribute("id").value());
            assert("Lab & Hall " + std::to_string(result_ids.n) == e.child_value("sensor"));
            result_ids.add(e.attribute("id").value());
        }
    }
    return result_ids;
}

// Keep the counted result observable without timing tree traversal or printing.
static volatile uint64_t sink;

template<class F>
void measure(int warmups, int samples, F run) {
    using namespace std::chrono;
    if (!samples) {
        Counts c = run();
        std::cout << c.n << ' ' << c.sum << '\n';
        return;
    }
    std::vector<long long> timings;
    timings.reserve(samples);
    for (int i = -warmups; i < samples; ++i) {
        auto start = steady_clock::now();
        Counts c = run();
        auto ns = duration_cast<nanoseconds>(steady_clock::now() - start);
        sink = c.n + c.sum;
        if (i >= 0) timings.push_back(ns.count());
    }
    for (auto ns : timings) std::cout << ns << '\n';
}

int main(int argc, char **argv) {
    if (argc != 6) return 2;
    std::string_view adapter(argv[1]);
    std::string_view mode(argv[2]);
    int warmups = std::stoi(argv[4]), samples = std::stoi(argv[5]);
    if (warmups < 0 || samples < 0) return 2;
    std::string b(std::stoul(argv[3]), '\0');
    if (!std::cin.read(b.data(), b.size()) || std::cin.peek() != EOF) return 2;
    if (mode == "tree") {
        if (adapter == "libxml2-dom") measure(warmups, samples, [&]{ return libtree(b, !samples); });
        else if (adapter == "pugixml") measure(warmups, samples, [&]{ return pugitree(b, !samples); });
        else return 2;
    } else if (mode == "ids") {
        if (adapter == "expat") measure(warmups, samples, [&]{ return expat(b); });
        else if (adapter == "libxml2-reader") measure(warmups, samples, [&]{ return pull(b); });
        else if (adapter == "libxml2-sax") measure(warmups, samples, [&]{ return sax(b); });
        else return 2;
    } else return 2;
}
