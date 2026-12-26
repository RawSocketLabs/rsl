// Input for soapcpp2. The existing fixture has a list directly under Body.
#import "stlvector.h"
//gsoap s schema namespace: http://www.w3.org/2003/05/soap-envelope
//gsoap s schema elementForm: qualified
//gsoap d schema namespace: urn:example:inventory:v1
//gsoap d schema elementForm: qualified
struct d__Device {
    @unsigned int id 1;
    std::string d__Model 1;
    unsigned int d__SerialNumber 1;
    bool d__Enabled 1;
};
struct s__Body {
    std::vector<struct d__Device> d__Device;
};
struct s__Envelope {
    struct s__Body s__Body 1;
};
struct Reading {
    @unsigned int id 1;
    std::string sensor 1;
    int temperature 1;
    bool enabled 1;
};
struct Report {
    std::vector<struct Reading> Reading;
};
