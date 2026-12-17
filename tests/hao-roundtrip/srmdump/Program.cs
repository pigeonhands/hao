// SrmDump: emit a canonical JSON dump of a .NET module's type/field/method
// graph using Microsoft's System.Reflection.Metadata — the canonical reader hao
// is cross-checked against. The schema matches hao-roundtrip's `oracle` module.
//
//   dotnet run -c Release --project srmdump -- <input.dll> <output.json>

using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;
using System.Text.Json;
using System.Text.Json.Serialization;

internal static class Program
{
    private static int Main(string[] args)
    {
        if (args.Length < 2)
        {
            Console.Error.WriteLine("usage: SrmDump <input> <output.json>");
            return 2;
        }

        using var stream = File.OpenRead(args[0]);
        using var pe = new PEReader(stream);
        if (!pe.HasMetadata)
        {
            Console.Error.WriteLine("not a .NET image");
            return 3;
        }
        var reader = pe.GetMetadataReader();

        var dump = new OracleDump
        {
            Module = reader.GetString(reader.GetModuleDefinition().Name),
            Types = new List<OracleType>(),
        };

        foreach (var handle in reader.TypeDefinitions)
        {
            var td = reader.GetTypeDefinition(handle);
            if (reader.GetString(td.Name) == "<Module>")
            {
                continue;
            }

            var fields = new List<OracleField>();
            foreach (var fh in td.GetFields())
            {
                var fd = reader.GetFieldDefinition(fh);
                fields.Add(new OracleField
                {
                    Name = reader.GetString(fd.Name),
                    Attributes = (uint)fd.Attributes,
                });
            }
            fields.Sort(static (a, b) => string.CompareOrdinal(a.Name, b.Name));

            var methods = new List<OracleMethod>();
            foreach (var mh in td.GetMethods())
            {
                var md = reader.GetMethodDefinition(mh);
                methods.Add(new OracleMethod
                {
                    Name = reader.GetString(md.Name),
                    ParameterCount = SignatureParameterCount(reader, md),
                    Attributes = (uint)md.Attributes,
                    ImplAttributes = (uint)md.ImplAttributes,
                });
            }
            methods.Sort(static (a, b) =>
            {
                int c = string.CompareOrdinal(a.Name, b.Name);
                return c != 0 ? c : a.ParameterCount.CompareTo(b.ParameterCount);
            });

            dump.Types.Add(new OracleType
            {
                FullName = FullName(reader, handle),
                Attributes = (uint)td.Attributes,
                BaseType = BaseTypeName(reader, td.BaseType),
                Fields = fields,
                Methods = methods,
            });
        }
        dump.Types.Sort(static (a, b) => string.CompareOrdinal(a.FullName, b.FullName));

        var options = new JsonSerializerOptions
        {
            PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
            DefaultIgnoreCondition = JsonIgnoreCondition.Never,
            WriteIndented = true,
        };
        File.WriteAllText(args[1], JsonSerializer.Serialize(dump, options));
        return 0;
    }

    // The signature blob encodes the parameter count directly after the calling
    // convention (and the generic arity, if generic) — no full decode needed.
    private static uint SignatureParameterCount(MetadataReader reader, MethodDefinition md)
    {
        var blob = reader.GetBlobReader(md.Signature);
        var header = blob.ReadSignatureHeader();
        if (header.IsGeneric)
        {
            blob.ReadCompressedInteger();
        }
        return (uint)blob.ReadCompressedInteger();
    }

    // Namespace-qualified name; nested types join to their declaring type with
    // '/', matching hao's TypeDef::full_name.
    private static string FullName(MetadataReader reader, TypeDefinitionHandle handle)
    {
        var td = reader.GetTypeDefinition(handle);
        string name = reader.GetString(td.Name);
        if (td.IsNested)
        {
            return FullName(reader, td.GetDeclaringType()) + "/" + name;
        }
        string ns = reader.GetString(td.Namespace);
        return ns.Length == 0 ? name : ns + "." + name;
    }

    private static string? BaseTypeName(MetadataReader reader, EntityHandle handle)
    {
        if (handle.IsNil)
        {
            return null;
        }
        switch (handle.Kind)
        {
            case HandleKind.TypeDefinition:
                return FullName(reader, (TypeDefinitionHandle)handle);
            case HandleKind.TypeReference:
                var tr = reader.GetTypeReference((TypeReferenceHandle)handle);
                string ns = reader.GetString(tr.Namespace);
                string name = reader.GetString(tr.Name);
                return ns.Length == 0 ? name : ns + "." + name;
            default:
                return "<" + handle.Kind + ">";
        }
    }
}

internal sealed class OracleDump
{
    public string Module { get; set; } = "";
    public List<OracleType> Types { get; set; } = new();
}

internal sealed class OracleType
{
    public string FullName { get; set; } = "";
    public uint Attributes { get; set; }
    public string? BaseType { get; set; }
    public List<OracleField> Fields { get; set; } = new();
    public List<OracleMethod> Methods { get; set; } = new();
}

internal sealed class OracleField
{
    public string Name { get; set; } = "";
    public uint Attributes { get; set; }
}

internal sealed class OracleMethod
{
    public string Name { get; set; } = "";
    public uint ParameterCount { get; set; }
    public uint Attributes { get; set; }
    public uint ImplAttributes { get; set; }
}
