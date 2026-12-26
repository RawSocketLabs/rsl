enum Color { RED = -3, GREEN = 5 };
enum Huge { BIG = 0x100000002ULL, LARGEST = 0xffffffffffffffffULL };
struct Sample {
    unsigned tag;
    union { struct { unsigned enabled:1, mode:7; int count; }; long total; };
    enum Color color;
    enum Huge huge;
    struct Sample *next;
};
struct Sample samples[2];
