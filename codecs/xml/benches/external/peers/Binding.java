import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.lang.ref.Reference;
import java.util.List;
import javax.xml.stream.*;
import jakarta.xml.bind.*;
import jakarta.xml.bind.annotation.*;

public class Binding {
    static final String SOAP = "http://www.w3.org/2003/05/soap-envelope";
    static final String INV = "urn:example:inventory:v1";

    @XmlRootElement(name = "Report")
    public static class Report {
        @XmlElement(name = "Reading") public List<Reading> rows;
    }
    @XmlType(propOrder = {"sensor", "temperature", "enabled"})
    public static class Reading {
        @XmlAttribute public int id;
        public String sensor;
        public int temperature;
        public boolean enabled;
    }
    @XmlRootElement(name = "Envelope", namespace = SOAP)
    public static class Envelope {
        @XmlElement(name = "Body", namespace = SOAP) public Body body;
    }
    public static class Body {
        @XmlElement(name = "Device", namespace = INV) public List<Device> devices;
    }
    @XmlType(propOrder = {"model", "serial", "enabled"})
    public static class Device {
        @XmlAttribute public int id;
        @XmlElement(name = "Model", namespace = INV) public String model;
        @XmlElement(name = "SerialNumber", namespace = INV) public int serial;
        @XmlElement(name = "Enabled", namespace = INV) public boolean enabled;
    }

    static byte[] encode(Marshaller writer, Object model) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        writer.marshal(model, out);
        return out.toByteArray();
    }
    record Counts(int n, long sum) {}
    static Counts scan(XMLInputFactory f, byte[] bytes) throws Exception {
        XMLStreamReader r = f.createXMLStreamReader(new ByteArrayInputStream(bytes));
        int count = 0;
        long sum = 0;
        while (r.hasNext()) {
            if (r.next() == XMLStreamConstants.START_ELEMENT && "Reading".equals(r.getLocalName())
                    && r.getNamespaceURI() == null) {
                sum += Long.parseLong(r.getAttributeValue("", "id"));
                ++count;
            }
        }
        r.close();
        return new Counts(count, sum);
    }
    @FunctionalInterface interface Job { Object run() throws Exception; }
    static void measure(Job job, int warmups, int samples) throws Exception {
        long[] times = new long[samples];
        for (int i = -warmups; i < samples; i++) {
            long start = System.nanoTime();
            Object value = job.run();
            long elapsed = System.nanoTime() - start;
            Reference.reachabilityFence(value);
            if (i >= 0) times[i] = elapsed;
        }
        for (long ns : times) System.out.println(ns);
    }

    public static void main(String[] args) throws Exception {
        String mode = args[0];
        int size = Integer.parseInt(args[1]);
        int warmups = Integer.parseInt(args[2]), samples = Integer.parseInt(args[3]);
        byte[] bytes = new byte[size];
        new java.io.DataInputStream(System.in).readFully(bytes);
        if (mode.equals("ids")) {
            XMLInputFactory parser = XMLInputFactory.newDefaultFactory();
            parser.setProperty(XMLInputFactory.IS_NAMESPACE_AWARE, true);
            if (samples == 0) {
                Counts counts = scan(parser, bytes);
                System.out.println(counts.n + " " + counts.sum);
            } else measure(() -> scan(parser, bytes), warmups, samples);
            return;
        }

        Class<?> model = switch (mode) {
            case "soap-read" -> Envelope.class;
            case "report-read", "report-write" -> Report.class;
            default -> throw new IllegalArgumentException(mode);
        };
        JAXBContext context = JAXBContext.newInstance(model);
        Unmarshaller reader = context.createUnmarshaller();
        if (samples == 0 || mode.equals("report-write")) {
            Marshaller writer = context.createMarshaller();
            writer.setProperty(Marshaller.JAXB_FRAGMENT, true);
            Object value = reader.unmarshal(new ByteArrayInputStream(bytes));
            if (samples == 0) System.out.write(encode(writer, value));
            else measure(() -> encode(writer, value), warmups, samples);
        } else {
            measure(() -> reader.unmarshal(new ByteArrayInputStream(bytes)), warmups, samples);
        }
    }
}
