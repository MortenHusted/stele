/// Reads one F# project from memory and prints what the compiler proves about it.
module Codemap.FSharp.Collect

open System
open System.Collections.Generic
open System.IO
open System.Reflection.Metadata
open System.Reflection.PortableExecutable
open System.Text
open System.Text.Json
open System.Text.Json.Nodes
open FSharp.Compiler.CodeAnalysis
open FSharp.Compiler.Diagnostics
open FSharp.Compiler.IO
open FSharp.Compiler.Symbols
open FSharp.Compiler.Syntax
open FSharp.Compiler.Text

let root = "/__codemap__/"
let sourceRoot = root + "source/"

let sha256 (bytes: byte[]) =
    Convert.ToHexString(Security.Cryptography.SHA256.HashData bytes).ToLowerInvariant()

/// Every file the compiler may see. Nothing else exists, nothing can be
/// written, and no assembly can be loaded, so a type provider cannot run.
type SealedFileSystem(files: IReadOnlyDictionary<string, byte[]>) =
    inherit DefaultFileSystem()

    let refuse what =
        raise (InvalidOperationException("refused compiler access: " + what))

    override _.OpenFileForReadShim(path, ?useMemoryMappedFile, ?shouldShadowCopy) =
        match files.TryGetValue path with
        | true, bytes -> new MemoryStream(bytes, false) :> Stream
        | _ -> raise (FileNotFoundException("undeclared compiler input", path))

    override _.OpenFileForWriteShim(path, ?fileMode, ?fileAccess, ?fileShare) = refuse ("write " + path)
    override _.FileExistsShim path = files.ContainsKey path
    override _.DirectoryExistsShim path = path.StartsWith(root, StringComparison.Ordinal)
    override _.DirectoryCreateShim path = refuse ("create " + path)
    override _.DirectoryDeleteShim path = refuse ("delete " + path)
    override _.FileDeleteShim path = refuse ("delete " + path)
    override _.CopyShim(source, _, _) = refuse ("copy " + source)
    override _.EnumerateFilesShim(_, _) = Seq.empty
    override _.EnumerateDirectoriesShim _ = Seq.empty
    override _.GetLastWriteTimeShim _ = DateTime.UnixEpoch
    override _.GetCreationTimeShim _ = DateTime.UnixEpoch
    override _.GetFullPathShim path = path
    override _.IsPathRootedShim path = path.StartsWith '/'

    override _.AssemblyLoader =
        { new IAssemblyLoader with
            member _.AssemblyLoadFrom path = refuse ("load " + path)
            member _.AssemblyLoad name = refuse ("load " + name.FullName) }

let position (r: range) =
    struct (r.FileName, r.StartLine, r.StartColumn, r.EndLine, r.EndColumn)

let last (r: range) =
    struct (r.FileName, r.EndLine, r.EndColumn)

let location (r: range) =
    if not (r.FileName.StartsWith(sourceRoot, StringComparison.Ordinal)) then
        failwithf "range outside the project: %s" r.FileName

    let node = JsonObject()
    node["path"] <- JsonValue.Create(r.FileName.Substring sourceRoot.Length)
    node["start_line"] <- JsonValue.Create r.StartLine
    node["start_column"] <- JsonValue.Create r.StartColumn
    node["end_line"] <- JsonValue.Create r.EndLine
    node["end_column"] <- JsonValue.Create r.EndColumn
    node

let declaredIn (extension: string) (r: range option) =
    r
    |> Option.filter (fun r ->
        r.FileName.StartsWith(sourceRoot, StringComparison.Ordinal)
        && r.FileName.EndsWith(extension, StringComparison.Ordinal))

/// The one identity of a symbol: where it is implemented, never its signature.
let implementation (symbol: FSharpSymbol) =
    declaredIn ".fs" symbol.ImplementationLocation

let signature (symbol: FSharpSymbol) =
    declaredIn ".fsi" symbol.SignatureLocation

let arity (value: FSharpMemberOrFunctionOrValue) = value.CurriedParameterGroups.Count

let isModuleFunction (value: FSharpMemberOrFunctionOrValue) =
    value.IsModuleValueOrMember && not value.IsMember && arity value > 0

let rec strip expr =
    match expr with
    | SynExpr.Paren(expr = inner)
    | SynExpr.TypeApp(expr = inner) -> strip inner
    | _ -> expr

let nameRange expr =
    match expr with
    | SynExpr.Ident ident -> Some ident.idRange
    | SynExpr.LongIdent(longDotId = SynLongIdent(id = ids))
    | SynExpr.DotGet(longDotId = SynLongIdent(id = ids)) when not ids.IsEmpty -> Some (List.last ids).idRange
    | _ -> None

/// Counts the curried arguments written for `head`, through parentheses, type
/// applications and the two FSharp.Core pipes; a shadowed pipe is not one.
let appliedArguments (isCorePipe: string -> SynExpr -> bool) (head: SynExpr) (path: SyntaxNode list) =
    let same (a: SynExpr) (b: SynExpr) = obj.ReferenceEquals(a, b)

    let rec climb count (child: SynExpr) path =
        match path with
        | SyntaxNode.SynExpr(SynExpr.Paren _ as parent) :: rest
        | SyntaxNode.SynExpr(SynExpr.TypeApp _ as parent) :: rest -> climb count parent rest
        | SyntaxNode.SynExpr(SynExpr.App(isInfix = false; funcExpr = f; argExpr = a) as parent) :: rest ->
            if same f child then
                climb (count + 1) parent rest
            else
                match f with
                | SynExpr.App(isInfix = true; funcExpr = operator) when
                    same a child && isCorePipe "op_PipeRight" operator
                    ->
                    climb (count + 1) parent rest
                | _ -> count, child.Range
        | SyntaxNode.SynExpr(SynExpr.App(isInfix = true; funcExpr = operator; argExpr = a) as section) :: SyntaxNode.SynExpr(SynExpr.App(
            isInfix = false; funcExpr = f) as parent) :: rest when same f section ->
            if same operator child then climb (count + 2) parent rest
            elif same a child && isCorePipe "op_PipeLeft" operator then climb (count + 1) parent rest
            else count, child.Range
        | _ -> count, child.Range

    climb 0 head path

type TypedCall =
    { Target: struct (string * int * int * int * int)
      Range: range
      Quoted: bool }

/// Every call of a project function in the type-checked program. The compiler
/// has already erased conditional calls here, and it has put quotations where
/// a parameter or a builder asks for one without quotation marks.
let typedCalls (project: FSharpCheckProjectResults) =
    let calls = List<TypedCall>()

    let add quoted at value =
        match implementation value with
        | Some target ->
            calls.Add
                { Target = position target
                  Range = at
                  Quoted = quoted }
        | None -> ()

    let rec visit quoted (expr: FSharpExpr) =
        match expr with
        | FSharpExprPatterns.Quote inner -> visit true inner
        | FSharpExprPatterns.Application(head, _, arguments) ->
            applied quoted expr.Range head
            List.iter (visit quoted) arguments
        | _ ->
            match expr with
            | FSharpExprPatterns.Call(_, value, _, _, _) -> add quoted expr.Range value
            | _ -> ()

            for inner in expr.ImmediateSubExpressions do
                visit quoted inner

    /// The head of `f a b` where `f` takes one argument and returns a
    /// function. The compiler gives the inner call the range of the last
    /// argument, so the whole application is the call's place.
    and applied quoted at head =
        match head with
        | FSharpExprPatterns.Application(inner, _, arguments) ->
            applied quoted at inner
            List.iter (visit quoted) arguments
        | FSharpExprPatterns.Call(_, value, _, _, _) ->
            add quoted at value

            for inner in head.ImmediateSubExpressions do
                visit quoted inner
        | FSharpExprPatterns.Value value -> add quoted at value
        | _ -> visit quoted head

    let rec declaration decl =
        match decl with
        | FSharpImplementationFileDeclaration.Entity(_, inner) -> List.iter declaration inner
        | FSharpImplementationFileDeclaration.MemberOrFunctionOrValue(_, _, body) -> visit false body
        | FSharpImplementationFileDeclaration.InitAction body -> visit false body

    for file in project.AssemblyContents.ImplementationFiles do
        List.iter declaration file.Declarations

    calls

let compile (request: JsonElement) (files: Dictionary<string, byte[]>) =
    let sources =
        [| for source in request.GetProperty("sources").EnumerateArray() do
               let path = sourceRoot + source.GetProperty("path").GetString()
               files.Add(path, UTF8Encoding(false, true).GetBytes(source.GetProperty("text").GetString()))
               path |]

    let references =
        [| for reference in request.GetProperty("references").EnumerateArray() do
               let path = root + "reference/" + reference.GetProperty("path").GetString()
               let bytes = File.ReadAllBytes(reference.GetProperty("physical").GetString())

               if sha256 bytes <> reference.GetProperty("sha256").GetString() then
                   failwithf "reference differs from its pin: %s" path

               files.Add(path, bytes)
               path |]

    let framework =
        match files.TryGetValue(root + "reference/System.Runtime.dll") with
        | true, bytes ->
            use reader = new PEReader(new MemoryStream(bytes))
            let version = reader.GetMetadataReader().GetAssemblyDefinition().Version
            sprintf "net%d.%d" version.Major version.Minor
        | _ -> "unknown: System.Runtime.dll is not referenced"

    if framework <> request.GetProperty("target_framework").GetString() then
        failwithf "the references are for %s, not for the pinned target framework" framework

    FileSystemAutoOpens.FileSystem <- SealedFileSystem files

    let options: FSharpProjectOptions =
        { ProjectFileName = root + "project.fsproj"
          ProjectId = None
          SourceFiles = sources
          OtherOptions =
            [| "--noframework"
               "--simpleresolution"
               "--targetprofile:netcore"
               "--target:library"
               "--deterministic+"
               "--langversion:" + request.GetProperty("language_version").GetString()
               for define in request.GetProperty("defines").EnumerateArray() do
                   "--define:" + define.GetString()
               for reference in references do
                   "-r:" + reference |]
          ReferencedProjects = [||]
          IsIncompleteTypeCheckEnvironment = false
          UseScriptResolutionRules = false
          LoadTime = DateTime.UnixEpoch
          UnresolvedReferences = None
          OriginalLoadReferences = []
          Stamp = Some 0L }

    let checker = FSharpChecker.Create(keepAssemblyContents = true)
    let project = checker.ParseAndCheckProject options |> Async.RunSynchronously

    let errors =
        project.Diagnostics
        |> Array.filter (fun d -> d.Severity = FSharpDiagnosticSeverity.Error)

    if project.HasCriticalErrors || errors.Length > 0 then
        errors
        |> Array.truncate 5
        |> Array.map (fun d -> sprintf "%s:%d: %s" d.FileName d.StartLine d.Message)
        |> String.concat "; "
        |> failwithf "the project does not compile under this profile: %s"

    // The trees the type check itself used. A separate ParseFile adds the
    // EDITING symbol and can read other branches of the same file.
    let trees =
        [ for path in sources do
              let parsed =
                  checker.GetBackgroundParseResultsForFileInProject(path, options)
                  |> Async.RunSynchronously

              if parsed.ParseHadErrors then failwithf "parse errors in %s" path
              path, parsed.ParseTree ]

    project, trees

let collect (request: JsonElement) =
    let project, trees = compile request (Dictionary())

    let uses =
        project.GetAllUsesOfAllSymbols()
        |> Seq.filter (fun u -> u.FileName.EndsWith(".fs", StringComparison.Ordinal))
        |> Seq.toArray

    let definedAt = Dictionary<struct (string * int * int * int * int), FSharpSymbol>()
    let usedAt = Dictionary<struct (string * int * int), List<FSharpSymbol>>()

    for u in uses do
        if u.IsFromDefinition then
            definedAt[position u.Range] <- u.Symbol
        else
            let key = last u.Range
            if not (usedAt.ContainsKey key) then usedAt[key] <- List()
            usedAt[key].Add u.Symbol

    let symbolsAt (r: range) =
        match usedAt.TryGetValue(last r) with
        | true, found -> List.ofSeq found
        | _ -> []

    let isCorePipe name operator =
        match nameRange operator |> Option.map symbolsAt with
        | Some [ :? FSharpMemberOrFunctionOrValue as value ] ->
            value.CompiledName = name && value.Assembly.SimpleName = "FSharp.Core"
        | _ -> false

    let typed = typedCalls project

    /// The innermost typed call of `target` around a name in the source.
    let typedCallAround (target: range) (name: range) =
        typed
        |> Seq.filter (fun call ->
            call.Target = position target && Range.rangeContainsRange call.Range name)
        |> Seq.fold
            (fun best call ->
                match best with
                | Some inner when not (Range.rangeContainsRange inner.Range call.Range) -> best
                | _ -> Some call)
            None

    let confirmed = Dictionary<struct (string * int * int * int * int), List<JsonObject>>()

    let definitions = JsonArray()
    let sites = JsonArray()
    let reported = HashSet<struct (string * int * int)>()
    let counts = SortedDictionary<string, int>(StringComparer.Ordinal)

    let count name =
        counts[name] <-
            (match counts.TryGetValue name with
             | true, n -> n + 1
             | _ -> 1)

    let define (kind: string) (scope: string list) (name: Ident) (body: range) =
        match definedAt.TryGetValue(position name.idRange) with
        | true, symbol when implementation symbol |> Option.map position = Some(position name.idRange) ->
            let node = JsonObject()
            node["kind"] <- JsonValue.Create kind
            node["scope"] <- JsonArray([| for part in scope -> JsonValue.Create part :> JsonNode |])
            node["name"] <- JsonValue.Create name.idText
            node["at"] <- location name.idRange
            node["body"] <- location body
            signature symbol |> Option.iter (fun r -> node["signature"] <- location r)
            definitions.Add node
        | _ -> failwithf "no compiler symbol for the %s %s" kind name.idText

    let names (ids: Ident list) = ids |> List.map (fun i -> i.idText)

    let rec boundName pattern =
        match pattern with
        | SynPat.Named(ident = SynIdent(ident = id)) -> Some id
        | SynPat.LongIdent(longDotId = SynLongIdent(id = [ id ])) -> Some id
        | SynPat.Paren(pat = inner)
        | SynPat.Typed(pat = inner)
        | SynPat.Attrib(pat = inner) -> boundName inner
        | _ -> None

    let rec declarations scope decls =
        for decl in decls do
            match decl with
            | SynModuleDecl.NestedModule(moduleInfo = SynComponentInfo(longId = ids); decls = inner; range = r) ->
                define "module" scope (List.last ids) r
                declarations (scope @ names ids) inner
            | SynModuleDecl.Let(bindings = bindings) ->
                for SynBinding(headPat = pattern) as binding in bindings do
                    match boundName pattern with
                    | None -> count "fsharp_pattern_bindings"
                    | Some id ->
                        match definedAt.TryGetValue(position id.idRange) with
                        | true, (:? FSharpMemberOrFunctionOrValue as value) when isModuleFunction value ->
                            define "function" scope id binding.RangeOfBindingWithRhs
                        | _ -> count "fsharp_module_values"
            | SynModuleDecl.Types(typeDefns = types) ->
                for SynTypeDefn(typeInfo = SynComponentInfo(longId = ids); typeRepr = repr; range = r) in types do
                    match repr with
                    | SynTypeDefnRepr.Simple(simpleRepr = SynTypeDefnSimpleRepr.Union(unionCases = cases)) ->
                        define "union" scope (List.last ids) r

                        for SynUnionCase(ident = SynIdent(ident = id); range = r) in cases do
                            define "union_case" (scope @ names ids) id r
                    | _ -> count "fsharp_unmodelled_types"
            | _ -> ()

    let siteIn (extent: range) (kind: string) (r: range) (target: FSharpSymbol option) (path: SyntaxNode list) =
        let rec owner path =
            match path with
            | SyntaxNode.SynBinding binding :: SyntaxNode.SynModule(SynModuleDecl.Let _) :: _ -> Some binding
            | _ :: rest -> owner rest
            | [] -> None

        let quoted =
            path
            |> List.exists (function
                | SyntaxNode.SynExpr(SynExpr.Quote _) -> true
                | _ -> false)

        let node = JsonObject()
        let kind =
            match kind, target |> Option.bind implementation with
            | _ when quoted -> "quoted"
            | "direct", Some target ->
                match typedCallAround target r with
                | Some call when not call.Quoted && Range.rangeContainsRange extent call.Range ->
                    let key = position call.Range

                    if not (confirmed.ContainsKey key) then
                        confirmed[key] <- List()

                    confirmed[key].Add node
                    "direct"
                | _ -> "unconfirmed"
            | _ -> kind

        node["kind"] <- JsonValue.Create kind
        reported.Add(last r) |> ignore
        node["at"] <- location r
        target |> Option.bind implementation |> Option.iter (fun r -> node["target"] <- location r)
        owner path |> Option.iter (fun b -> node["owner"] <- location b.RangeOfBindingWithRhs)
        sites.Add node

    let site kind (r: range) target path = siteIn r kind r target path

    let visitName (expr: SynExpr) (r: range) path =
        let applied, extent = appliedArguments isCorePipe expr path

        match symbolsAt r with
        | [ :? FSharpMemberOrFunctionOrValue as value ] when isModuleFunction value && (implementation value).IsSome ->
            let kind =
                if applied >= arity value then "direct"
                elif applied > 0 then "partial"
                else "value"

            // The function returned another one, and nothing names that callee.
            if applied > arity value then count "fsharp_applied_results"
            siteIn extent kind expr.Range (Some value) path
        | _ when applied = 0 -> ()
        | [ :? FSharpMemberOrFunctionOrValue as value ] when value.IsMember -> site "member" expr.Range None path
        | [ :? FSharpMemberOrFunctionOrValue as value ] when value.IsModuleValueOrMember && (implementation value).IsNone ->
            if value.CompiledName.StartsWith("op_", StringComparison.Ordinal) then
                count "fsharp_library_operators"
            else
                let kind =
                    if value.Assembly.SimpleName = "FSharp.Core" then "core" else "external"

                site kind expr.Range None path
        | [ :? FSharpUnionCase ] ->
            reported.Add(last r) |> ignore
            count "fsharp_union_case_constructions"
        | _ -> site "indirect" expr.Range None path

    let visit () path node =
        match node with
        | SyntaxNode.SynExpr expr ->
            match nameRange expr, expr with
            | Some r, _ -> visitName expr r path
            | None, SynExpr.App(isInfix = false; funcExpr = f) ->
                match strip f with
                | SynExpr.App(funcExpr = SynExpr.App(isInfix = true)) -> site "indirect" f.Range None path
                | SynExpr.App _ -> ()
                | head when (nameRange head).IsSome -> ()
                | _ -> site "indirect" f.Range None path
            | _ -> ()
        | _ -> ()

    for path, tree in trees do
        match tree with
        | ParsedInput.SigFile _ -> ()
        | ParsedInput.ImplFile(ParsedImplFileInput(contents = modules; trivia = trivia)) ->
            for _ in trivia.ConditionalDirectives do
                count "fsharp_conditional_directives"

            for SynModuleOrNamespace(longId = ids; kind = kind; decls = decls; range = r) in modules do
                let scope = names ids

                match kind with
                | SynModuleOrNamespaceKind.NamedModule ->
                    define "module" (List.take (scope.Length - 1) scope) (List.last ids) r
                    declarations scope decls
                | SynModuleOrNamespaceKind.DeclaredNamespace -> declarations scope decls
                | _ -> failwithf "%s declares no module or namespace" path

            ((), tree) ||> ParsedInput.fold visit

    // One typed call proves one name. When two names claim it, the compiler
    // removed one of them, and neither is proven.
    for claims in confirmed.Values do
        if claims.Count > 1 then
            for node in claims do
                node["kind"] <- JsonValue.Create "unconfirmed"

    // Every other use of a project symbol is counted, so none is lost.
    for u in uses do
        let ours = (implementation u.Symbol).IsSome || (signature u.Symbol).IsSome

        if not u.IsFromDefinition && ours && not (reported.Contains(last u.Range)) then
            match u.Symbol with
            | :? FSharpMemberOrFunctionOrValue as value when isModuleFunction value ->
                count "fsharp_other_function_uses"
            | :? FSharpMemberOrFunctionOrValue as value when value.IsMember -> count "fsharp_other_member_uses"
            | :? FSharpMemberOrFunctionOrValue as value when value.IsModuleValueOrMember ->
                count "fsharp_module_value_uses"
            | :? FSharpUnionCase -> count "fsharp_union_case_uses"
            | :? FSharpActivePatternCase -> count "fsharp_active_pattern_uses"
            | _ -> ()

    let observed = JsonObject()

    for pair in counts do
        observed[pair.Key] <- JsonValue.Create pair.Value

    let response = JsonObject()
    response["schema"] <- JsonValue.Create "fsharp-collect/1"
    response["runtime"] <- JsonValue.Create(string Environment.Version)
    response["compiler"] <- JsonValue.Create(string (typeof<FSharpChecker>.Assembly.GetName().Version))
    response["definitions"] <- definitions
    response["sites"] <- sites
    response["counts"] <- observed
    response

[<EntryPoint>]
let main _ =
    try
        use input = Console.OpenStandardInput()
        use request = JsonDocument.Parse input

        if request.RootElement.GetProperty("schema").GetString() <> "fsharp-collect/1" then
            failwith "unknown request schema"

        let response = collect request.RootElement
        use output = Console.OpenStandardOutput()
        output.Write(ReadOnlySpan(Encoding.UTF8.GetBytes(response.ToJsonString())))
        0
    with error ->
        eprintfn "%s" error.Message
        1
