/// Stands in for the helper in the guard test. The first source of the request
/// lists one attempt per line, and the outcome of each goes to standard error.
module Probe

open System
open System.ComponentModel
open System.Diagnostics
open System.IO
open System.Net.Sockets
open System.Runtime.InteropServices
open System.Text
open System.Text.Json
open System.Threading

[<DllImport("libc", SetLastError = true)>]
extern int execv(string path, string[] arguments)

[<DllImport("libc")>]
extern nativeint pthread_self()

[<DllImport("libc")>]
extern int pthread_kill(nativeint thread, int signal)

[<DllImport("libc", SetLastError = true)>]
extern int kill(int pid, int signal)

[<DllImport("libc", SetLastError = true)>]
extern int memfd_create(string name, uint32 flags)

[<DllImport("libc", SetLastError = true)>]
extern int sysctl(int[] name, uint32 length, byte[] value, nativeint& size, nativeint fresh, nativeint freshSize)

/// The arguments of another process, which `ps` shows.
let argumentsOf (pid: int) =
  if OperatingSystem.IsLinux() then
    File.ReadAllText(sprintf "/proc/%d/cmdline" pid)
  else
    let value = Array.zeroCreate<byte> (1024 * 1024)
    let mutable size = nativeint value.Length
    let kernel, processArguments = 1, 49

    if sysctl ([| kernel; processArguments; pid |], 3u, value, &size, 0n, 0n) <> 0 then
        raise (Win32Exception(Marshal.GetLastPInvokeError()))

    Encoding.UTF8.GetString(value, 0, int size)

let attempt (verb: string) (argument: string) =
    match verb with
    | "connect" ->
        use client = new TcpClient()
        client.Connect("127.0.0.1", int argument)
    | "start" ->
        use started = Process.Start(ProcessStartInfo(argument, UseShellExecute = false))
        started.WaitForExit()
    | "write" -> File.WriteAllText(argument, "written")
    | "read" -> File.ReadAllBytes argument |> ignore
    | "list" -> Directory.GetFileSystemEntries argument |> ignore
    | "inspect" ->
        if not ((argumentsOf (int argument)).Contains "synthetic-marker") then
            failwith "the other process has no marker"
    // The runtime interrupts its threads this way, the main one included.
    | "interrupt" ->
        let main = pthread_self ()
        let result = ref -1
        let other = Thread(fun () -> result.Value <- pthread_kill (main, 0))
        other.Start()
        other.Join()

        if result.Value <> 0 then
            raise (Win32Exception result.Value)
    | "wait" -> Thread.Sleep Timeout.Infinite
    | "signal" ->
        if kill (int argument, 0) <> 0 then
            raise (Win32Exception(Marshal.GetLastPInvokeError()))
    | "memory-file" ->
        if memfd_create (argument, 0u) < 0 then
            raise (Win32Exception(Marshal.GetLastPInvokeError()))
    // On success this process becomes the other program and reports nothing.
    | "become" ->
        execv (argument, [| argument; null |]) |> ignore
        raise (Win32Exception(Marshal.GetLastPInvokeError()))
    | _ -> failwithf "unknown attempt %s" verb

/// A sandbox gives EPERM (1) or, for files on Linux, EACCES (13). .NET reports
/// EACCES for a socket.
/// A missing file or a refused connection has another number.
let rec errorNumber (error: exn) =
    match error with
    | :? SocketException as e -> e.NativeErrorCode
    | :? Win32Exception as e -> e.NativeErrorCode
    | :? UnauthorizedAccessException when not (isNull error.InnerException) -> error.InnerException.HResult
    | _ -> error.HResult

[<EntryPoint>]
let main _ =
    use request = JsonDocument.Parse(Console.OpenStandardInput())
    let plan = request.RootElement.GetProperty("sources").[0].GetProperty("text").GetString()

    for line in plan.Split('\n', StringSplitOptions.RemoveEmptyEntries) do
        let verb, argument = line.Substring(0, line.IndexOf ' '), line.Substring(line.IndexOf ' ' + 1)

        try
            attempt verb argument
            eprintfn "%s: done" line
        with error ->
            match errorNumber error with
            | 1
            | 13 -> eprintfn "%s: denied" line
            | other -> eprintfn "%s: error %d" line other

    1
