// SrmDump: emit a canonical JSON dump of a .NET module's type/field/method
// graph using Microsoft's System.Reflection.Metadata — the canonical reader hao
// is cross-checked against. The schema matches hao-roundtrip's `oracle` module.
//
//   dotnet run -c Release --project srmdump -- <input.dll> <output.json>

using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;
using System.Text.Json;
using System.Text.Json.Serialization;

internal static class Program
{
    private static int Main(string[] args)
    {
        if (args.Length >= 1 && args[0] == "pdb")
        {
            if (args.Length < 3)
            {
                Console.Error.WriteLine("usage: SrmDump pdb <input.pdb> <output.json>");
                return 2;
            }
            return DumpPdb(args[1], args[2]);
        }

        if (args.Length >= 1 && args[0] == "pelink")
        {
            if (args.Length < 4)
            {
                Console.Error.WriteLine("usage: SrmDump pelink <input.dll> <input.pdb> <output.json>");
                return 2;
            }
            return DumpPeLink(args[1], args[2], args[3]);
        }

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

    // Reads a standalone Portable PDB with SRM — the reference Portable-PDB
    // reader — and dumps its documents and per-method sequence points to the same
    // canonical JSON hao's PDB oracle produces, so the two can be compared.
    private static int DumpPdb(string input, string output)
    {
        using var stream = File.OpenRead(input);
        using var provider = MetadataReaderProvider.FromPortablePdbStream(stream);
        var reader = provider.GetMetadataReader();

        var documents = new List<string>();
        foreach (var dh in reader.Documents)
        {
            documents.Add(reader.GetString(reader.GetDocument(dh).Name));
        }
        documents.Sort(static (a, b) => string.CompareOrdinal(a, b));

        var methods = new List<PdbMethod>();
        foreach (var mh in reader.MethodDebugInformation)
        {
            var mdi = reader.GetMethodDebugInformation(mh);
            int rid = System.Reflection.Metadata.Ecma335.MetadataTokens.GetRowNumber(mh);

            var points = new List<PdbSequencePoint>();
            if (!mdi.SequencePointsBlob.IsNil)
            {
                foreach (var sp in mdi.GetSequencePoints())
                {
                    points.Add(new PdbSequencePoint
                    {
                        Offset = sp.Offset,
                        Hidden = sp.IsHidden,
                        StartLine = sp.IsHidden ? 0 : sp.StartLine,
                        StartColumn = sp.IsHidden ? 0 : sp.StartColumn,
                        EndLine = sp.IsHidden ? 0 : sp.EndLine,
                        EndColumn = sp.IsHidden ? 0 : sp.EndColumn,
                    });
                }
            }

            var mdHandle = System.Reflection.Metadata.Ecma335.MetadataTokens.MethodDefinitionHandle(rid);
            var scopes = new List<PdbScope>();
            foreach (var sh in reader.GetLocalScopes(mdHandle))
            {
                var scope = reader.GetLocalScope(sh);
                var variables = new List<PdbLocal>();
                foreach (var vh in scope.GetLocalVariables())
                {
                    var v = reader.GetLocalVariable(vh);
                    variables.Add(new PdbLocal
                    {
                        Index = v.Index,
                        Name = reader.GetString(v.Name),
                    });
                }
                scopes.Add(new PdbScope
                {
                    StartOffset = scope.StartOffset,
                    Length = scope.Length,
                    Variables = variables,
                });
            }

            if (points.Count == 0 && scopes.Count == 0)
            {
                continue;
            }
            methods.Add(new PdbMethod
            {
                Rid = rid,
                Document = points.Count > 0 && !mdi.Document.IsNil
                    ? reader.GetString(reader.GetDocument(mdi.Document).Name)
                    : "",
                SequencePoints = points,
                Scopes = scopes,
            });
        }
        methods.Sort(static (a, b) => a.Rid.CompareTo(b.Rid));

        // StateMachineMethod rows: a MoveNext method tied to its kickoff. SRM
        // exposes these through the MoveNext method's debug info.
        var stateMachines = new List<PdbStateMachineMethod>();
        foreach (var mh in reader.MethodDebugInformation)
        {
            var mdi = reader.GetMethodDebugInformation(mh);
            var kickoff = mdi.GetStateMachineKickoffMethod();
            if (!kickoff.IsNil)
            {
                stateMachines.Add(new PdbStateMachineMethod
                {
                    MoveNext = (uint)System.Reflection.Metadata.Ecma335.MetadataTokens.GetRowNumber(mh),
                    Kickoff = (uint)System.Reflection.Metadata.Ecma335.MetadataTokens.GetRowNumber(kickoff),
                });
            }
        }
        stateMachines.Sort(static (a, b) =>
        {
            int c = a.MoveNext.CompareTo(b.MoveNext);
            return c != 0 ? c : a.Kickoff.CompareTo(b.Kickoff);
        });

        // CustomDebugInformation rows: the kind GUID (as on-disk bytes) and the
        // payload length — enough to prove the row was sized and its #GUID/#Blob
        // offsets read without decoding each kind's format.
        var customDebug = new List<PdbCustomDebugInfo>();
        foreach (var ch in reader.CustomDebugInformation)
        {
            var cdi = reader.GetCustomDebugInformation(ch);
            customDebug.Add(new PdbCustomDebugInfo
            {
                Kind = ToHex(reader.GetGuid(cdi.Kind).ToByteArray()),
                ValueLength = (uint)(cdi.Value.IsNil ? 0 : reader.GetBlobReader(cdi.Value).Length),
            });
        }
        customDebug.Sort(static (a, b) =>
        {
            int c = string.CompareOrdinal(a.Kind, b.Kind);
            return c != 0 ? c : a.ValueLength.CompareTo(b.ValueLength);
        });

        var dump = new PdbDump
        {
            Documents = documents,
            Methods = methods,
            StateMachineMethods = stateMachines,
            CustomDebugInfo = customDebug,
        };
        var options = new JsonSerializerOptions
        {
            PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
            DefaultIgnoreCondition = JsonIgnoreCondition.Never,
            WriteIndented = true,
        };
        File.WriteAllText(output, JsonSerializer.Serialize(dump, options));
        return 0;
    }

    // Reads the PE's CodeView debug directory entry and the standalone PDB's own
    // id with SRM, and reports whether they pair — the match a .NET debugger makes
    // to load the PDB for the image.
    private static int DumpPeLink(string pe, string pdb, string output)
    {
        using var peStream = File.OpenRead(pe);
        using var reader = new PEReader(peStream);
        var entries = reader.ReadDebugDirectory();
        var link = new PeLink();
        foreach (var entry in entries)
        {
            if (entry.Type != DebugDirectoryEntryType.CodeView)
            {
                continue;
            }
            var cv = reader.ReadCodeViewDebugDirectoryData(entry);
            link.Path = cv.Path;
            link.Age = cv.Age;
            link.PeId = ToHex(CombineId(cv.Guid, entry.Stamp));
            link.PortableCodeView = entry.IsPortableCodeView;
            break;
        }

        using var pdbStream = File.OpenRead(pdb);
        using var provider = MetadataReaderProvider.FromPortablePdbStream(pdbStream);
        var pdbReader = provider.GetMetadataReader();
        link.PdbId = ToHex(pdbReader.DebugMetadataHeader!.Id.ToArray());
        link.Matches = link.PeId.Length > 0 && link.PeId == link.PdbId;

        var options = new JsonSerializerOptions
        {
            PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
            DefaultIgnoreCondition = JsonIgnoreCondition.Never,
            WriteIndented = true,
        };
        File.WriteAllText(output, JsonSerializer.Serialize(link, options));
        return 0;
    }

    // The 20-byte Portable-PDB id is the CodeView GUID (16, as stored) followed by
    // the debug entry's 4-byte stamp.
    private static byte[] CombineId(Guid guid, uint stamp)
    {
        var id = new byte[20];
        Array.Copy(guid.ToByteArray(), id, 16);
        BitConverter.GetBytes(stamp).CopyTo(id, 16);
        return id;
    }

    private static string ToHex(byte[] bytes)
    {
        var sb = new System.Text.StringBuilder(bytes.Length * 2);
        foreach (var b in bytes)
        {
            sb.Append(b.ToString("x2"));
        }
        return sb.ToString();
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

internal sealed class PdbDump
{
    public List<string> Documents { get; set; } = new();
    public List<PdbMethod> Methods { get; set; } = new();
    public List<PdbStateMachineMethod> StateMachineMethods { get; set; } = new();
    public List<PdbCustomDebugInfo> CustomDebugInfo { get; set; } = new();
}

internal sealed class PdbStateMachineMethod
{
    public uint MoveNext { get; set; }
    public uint Kickoff { get; set; }
}

internal sealed class PdbCustomDebugInfo
{
    public string Kind { get; set; } = "";
    public uint ValueLength { get; set; }
}

internal sealed class PdbMethod
{
    public int Rid { get; set; }
    public string Document { get; set; } = "";
    public List<PdbSequencePoint> SequencePoints { get; set; } = new();
    public List<PdbScope> Scopes { get; set; } = new();
}

internal sealed class PdbScope
{
    public int StartOffset { get; set; }
    public int Length { get; set; }
    public List<PdbLocal> Variables { get; set; } = new();
}

internal sealed class PdbLocal
{
    public int Index { get; set; }
    public string Name { get; set; } = "";
}

internal sealed class PeLink
{
    public string Path { get; set; } = "";
    public int Age { get; set; }
    public string PeId { get; set; } = "";
    public string PdbId { get; set; } = "";
    public bool Matches { get; set; }
    public bool PortableCodeView { get; set; }
}

internal sealed class PdbSequencePoint
{
    public int Offset { get; set; }
    public bool Hidden { get; set; }
    public int StartLine { get; set; }
    public int StartColumn { get; set; }
    public int EndLine { get; set; }
    public int EndColumn { get; set; }
}
