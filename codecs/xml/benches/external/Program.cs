using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Xml;
using System.Xml.Linq;
using System.Xml.Schema;
using System.Xml.Serialization;

[XmlRoot("Report")]
public class Report
{
    [XmlElement("Reading")] public List<Reading> Rows = [];
}

public class Reading
{
    [XmlAttribute("id")] public uint Id;
    [XmlElement("sensor")] public string Sensor = "";
    [XmlElement("temperature")] public int Temperature;
    [XmlElement("enabled")] public bool Enabled;
}

[XmlRoot("Envelope", Namespace = Soap)]
public class Envelope
{
    public const string Soap = "http://www.w3.org/2003/05/soap-envelope";
    public const string Inventory = "urn:example:inventory:v1";

    [XmlElement(Namespace = Soap)] public Body Body = new();
}

public class Body
{
    [XmlElement("Device", Namespace = Envelope.Inventory)] public List<Device> Devices = [];
}

public class Device
{
    [XmlAttribute("id")] public uint Id;
    [XmlElement(Namespace = Envelope.Inventory)] public string Model = "";
    [XmlElement(Namespace = Envelope.Inventory)] public uint SerialNumber;
    [XmlElement(Namespace = Envelope.Inventory)] public bool Enabled;
}

static class Program
{
    static int minimumWarmupMs;
    static readonly XmlReaderSettings Input = new() { DtdProcessing = DtdProcessing.Prohibit };
    static readonly XmlWriterSettings Output = new()
    {
        OmitXmlDeclaration = true,
        Encoding = new UTF8Encoding(false, true),
    };

    static object Decode(byte[] wire, XmlSerializer serializer)
    {
        using var reader = XmlReader.Create(new MemoryStream(wire, false), Input);
        var model = serializer.Deserialize(reader)!;
        while (reader.Read()) { } // Require document completion even after a successful binding.
        return model;
    }

    static byte[] Encode(object model, XmlSerializer serializer, XmlSerializerNamespaces namespaces)
    {
        using var buffer = new MemoryStream();
        using (var writer = XmlWriter.Create(buffer, Output))
            serializer.Serialize(writer, model, namespaces);
        return buffer.ToArray();
    }

    // Untimed control. Only the single Device payload has a schema in this WSDL.
    // Envelope and mandatory-header processing are separate SOAP responsibilities.
    static int CheckDevice(string wsdl)
    {
        using var contract = XmlReader.Create(wsdl, Input);
        using var schema = XDocument.Load(contract)
            .Descendants(XName.Get("schema", XmlSchema.Namespace)).Single().CreateReader();
        var schemas = new XmlSchemaSet { XmlResolver = null };
        schemas.Add(Envelope.Inventory, schema);
        schemas.Compile();
        using var reader = XmlReader.Create(Console.OpenStandardInput(), Input);
        var device = XDocument.Load(reader, LoadOptions.PreserveWhitespace).Root!
            .Elements(XName.Get("Body", Envelope.Soap)).Single().Elements().Single();
        if (device.Name != XName.Get("Device", Envelope.Inventory))
            throw new InvalidDataException("Expected one Device payload");
        try { new XDocument(device).Validate(schemas, null); }
        catch (XmlSchemaValidationException) { return 3; }
        return 0;
    }

    static (int, ulong) Scan(byte[] wire)
    {
        using var reader = XmlReader.Create(new MemoryStream(wire, false), Input);
        int count = 0;
        ulong sum = 0;
        while (reader.Read())
        {
            if (reader.NodeType == XmlNodeType.Element && reader.LocalName == "Reading"
                && reader.NamespaceURI.Length == 0)
            {
                sum += ulong.Parse(reader.GetAttribute("id")!, CultureInfo.InvariantCulture);
                ++count;
            }
        }
        return (count, sum);
    }

    // Query the runtime outside the time interval. Never force a collection.
    static void Measure<T>(Func<T> operation, int warmups, int samples)
    {
        var data = new (long ns, long bytes, int gen0, int gen1, int gen2, long pauseNs)[samples];

        // A count alone can end before the tiered JIT promotes hot methods.
        long started = Stopwatch.GetTimestamp();
        int warmed = 0;
        while (warmed < warmups || (minimumWarmupMs > 0 &&
               Stopwatch.GetElapsedTime(started).TotalMilliseconds < minimumWarmupMs))
        {
            GC.KeepAlive(operation());
            ++warmed;
        }
        for (int i = 0; i < samples; ++i)
        {
            var collections = (GC.CollectionCount(0), GC.CollectionCount(1), GC.CollectionCount(2));
            var pause = GC.GetTotalPauseDuration();
            long bytes = GC.GetAllocatedBytesForCurrentThread();
            long start = Stopwatch.GetTimestamp();
            var result = operation();
            long elapsed = Stopwatch.GetTimestamp() - start;
            // Widen first so even a long descheduling delay is recorded intact.
            data[i] = ((long)((Int128)elapsed * 1_000_000_000 / Stopwatch.Frequency),
                       GC.GetAllocatedBytesForCurrentThread() - bytes,
                       GC.CollectionCount(0) - collections.Item1,
                       GC.CollectionCount(1) - collections.Item2,
                       GC.CollectionCount(2) - collections.Item3,
                       (GC.GetTotalPauseDuration() - pause).Ticks * 100);
            GC.KeepAlive(result);
        }
        if (minimumWarmupMs > 0)
            Console.WriteLine($"warmups {warmed}");
        foreach (var s in data)
            Console.WriteLine($"{s.ns} {s.bytes} {s.gen0} {s.gen1} {s.gen2} {s.pauseNs}");
    }

    static int Main(string[] args)
    {
        if (args is ["check-device", var wsdl]) return CheckDevice(wsdl);
        if (args.Length is not (4 or 5)) return 2;
        minimumWarmupMs = args.Length == 5 ? int.Parse(args[4]) : 0;
        string mode = args[0];
        int warmups = int.Parse(args[2]), samples = int.Parse(args[3]);
        byte[] wire = new byte[int.Parse(args[1])];
        using var input = Console.OpenStandardInput();
        input.ReadExactly(wire);
        if (input.ReadByte() != -1) return 2;
        if (mode == "ids")
        {
            if (samples == 0)
            {
                var (count, sum) = Scan(wire);
                Console.WriteLine($"{count} {sum}");
            }
            else Measure(() => Scan(wire), warmups, samples);
            return 0;
        }

        if (mode is not ("report-read" or "report-write" or "soap-read" or "soap-write"))
            return 2;
        bool soap = mode.StartsWith("soap-", StringComparison.Ordinal);
        var serializer = new XmlSerializer(soap ? typeof(Envelope) : typeof(Report));
        var namespaces = new XmlSerializerNamespaces();
        if (soap)
        {
            namespaces.Add("s", Envelope.Soap);
            namespaces.Add("d", Envelope.Inventory);
        }
        else namespaces.Add("", "");

        if (samples > 0 && mode.EndsWith("-read", StringComparison.Ordinal))
        {
            Measure(() => Decode(wire, serializer), warmups, samples);
            return 0;
        }
        object model;
        try { model = Decode(wire, serializer); }
        catch (InvalidOperationException) { return 3; } // XmlSerializer wraps binding errors.
        catch (XmlException) { return 3; }
        if (samples == 0)
            Console.OpenStandardOutput().Write(Encode(model, serializer, namespaces));
        else
            Measure(() => Encode(model, serializer, namespaces), warmups, samples);
        return 0;
    }
}
