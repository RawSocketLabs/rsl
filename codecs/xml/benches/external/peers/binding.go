package main

import (
	"bytes"
	"encoding/xml"
	"fmt"
	"io"
	"os"
	"runtime"
	"strconv"
	"time"
)

type Report struct {
	XMLName xml.Name  `xml:"Report"`
	Rows    []Reading `xml:"Reading"`
}
type Reading struct {
	ID          uint32 `xml:"id,attr"`
	Sensor      string `xml:"sensor"`
	Temperature int32  `xml:"temperature"`
	Enabled     bool   `xml:"enabled"`
}
type Envelope struct {
	XMLName xml.Name `xml:"http://www.w3.org/2003/05/soap-envelope Envelope"`
	Body    Body     `xml:"http://www.w3.org/2003/05/soap-envelope Body"`
}
type Body struct {
	Devices []Device `xml:"urn:example:inventory:v1 Device"`
}
type Device struct {
	ID           uint32 `xml:"id,attr"`
	Model        string `xml:"urn:example:inventory:v1 Model"`
	SerialNumber uint32 `xml:"urn:example:inventory:v1 SerialNumber"`
	Enabled      bool   `xml:"urn:example:inventory:v1 Enabled"`
}

func must[T any](v T, e error) T {
	if e != nil {
		panic(e)
	}
	return v
}
func decode[T any](b []byte) *T {
	v := new(T)
	decoder := xml.NewDecoder(bytes.NewReader(b))
	if e := decoder.Decode(v); e != nil {
		panic(e)
	}
	if _, err := decoder.Token(); err != io.EOF {
		panic("trailing data after document")
	}
	return v
}

type counts struct{ n, sum uint64 }

func scan(b []byte) counts {
	d := xml.NewDecoder(bytes.NewReader(b))
	var c counts
	for {
		t, e := d.Token()
		if e == io.EOF {
			return c
		}
		if e != nil {
			panic(e)
		}
		if start, ok := t.(xml.StartElement); ok && start.Name == (xml.Name{Local: "Reading"}) {
			found := false
			for _, a := range start.Attr {
				if a.Name == (xml.Name{Local: "id"}) {
					c.sum += must(strconv.ParseUint(a.Value, 10, 64))
					c.n++
					found = true
					break
				}
			}
			if !found {
				panic("no id")
			}
		}
	}
}

func measure[T any](warmups, samples int, run func() T) {
	times := make([]int64, samples)
	for i := -warmups; i < samples; i++ {
		start := time.Now()
		result := run()
		elapsed := time.Since(start)
		runtime.KeepAlive(result)
		if i >= 0 {
			times[i] = elapsed.Nanoseconds()
		}
	}
	for _, ns := range times {
		fmt.Println(ns)
	}
}

func main() {
	mode := os.Args[1]
	b := make([]byte, must(strconv.Atoi(os.Args[2])))
	must(io.ReadFull(os.Stdin, b))
	warmups, samples := must(strconv.Atoi(os.Args[3])), must(strconv.Atoi(os.Args[4]))
	switch mode {
	case "ids":
		if samples == 0 {
			c := scan(b)
			fmt.Println(c.n, c.sum)
		} else {
			measure(warmups, samples, func() counts { return scan(b) })
		}
	case "soap-read":
		if samples == 0 {
			must(os.Stdout.Write(must(xml.Marshal(decode[Envelope](b)))))
		} else {
			measure(warmups, samples, func() *Envelope { return decode[Envelope](b) })
		}
	case "report-read", "report-write":
		if samples == 0 || mode == "report-write" {
			m := decode[Report](b)
			if samples == 0 {
				must(os.Stdout.Write(must(xml.Marshal(m))))
			} else {
				measure(warmups, samples, func() []byte { return must(xml.Marshal(m)) })
			}
		} else {
			measure(warmups, samples, func() *Report { return decode[Report](b) })
		}
	default:
		panic(mode)
	}
}
