// pstat: process measurements on Apple silicon without sudo. Build: swiftc -O pstat.swift -o pstat
//   pstat run    [-n 10] [-w 1] [--allow-fail] -- cmdA args... [--vs cmdB args...]
//   pstat launch [-n 5] [-s 5] [--any-layer] -- /path/App.app/Contents/MacOS/bin args... [--vs ...]
//   pstat idle   [-s 10] pid [pid...]        (adds the numbers of all pids and their descendants)
// A and B are interleaved ABBA. "real" needs all three: |change| > both interquartile ranges, rank-sum p < 0.01, and
// at least 1% of A. Energy is unreliable for processes shorter than about 50 ms.
import AppKit
import Darwin

struct Usage { var cpuMs = 0.0, instr = 0.0, footMB = 0.0, peakMB = 0.0, idleWk = 0.0, intWk = 0.0, energymJ = 0.0, readMB = 0.0, writeMB = 0.0 }
let tb: Double = { var t = mach_timebase_info_data_t(); mach_timebase_info(&t); return Double(t.numer) / Double(t.denom) }()

func usage(_ pid: pid_t) -> Usage? {
    var r = rusage_info_v6()
    let rc = withUnsafeMutablePointer(to: &r) { $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V6, $0) } }
    guard rc == 0 else { return nil }
    return Usage(cpuMs: Double(r.ri_user_time + r.ri_system_time) * tb / 1e6, instr: Double(r.ri_instructions) / 1e6,
                 footMB: Double(r.ri_phys_footprint) / 1048576, peakMB: Double(r.ri_lifetime_max_phys_footprint) / 1048576,
                 idleWk: Double(r.ri_pkg_idle_wkups), intWk: Double(r.ri_interrupt_wkups), energymJ: Double(r.ri_energy_nj) / 1e6,
                 readMB: Double(r.ri_diskio_bytesread) / 1048576, writeMB: Double(r.ri_diskio_byteswritten) / 1048576)
}
func children(_ pid: pid_t) -> [pid_t] {
    var buf = [pid_t](repeating: 0, count: 2048)
    let n = proc_listchildpids(pid, &buf, Int32(buf.count * MemoryLayout<pid_t>.size))
    guard n > 0 else { return [] }
    return buf.prefix(Int(n)).filter { $0 > 0 }.flatMap { [$0] + children($0) }
}
func now() -> Double { Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW)) / 1e6 }
func die(_ s: String) -> Never { FileHandle.standardError.write((s + "\n").data(using: .utf8)!); exit(2) }

func spawn(_ cmd: [String]) -> pid_t {
    var fa: posix_spawn_file_actions_t?; posix_spawn_file_actions_init(&fa)
    posix_spawn_file_actions_addopen(&fa, 0, "/dev/null", O_RDONLY, 0)
    posix_spawn_file_actions_addopen(&fa, 1, "/dev/null", O_WRONLY, 0)
    if getenv("PSTAT_STDERR") == nil { posix_spawn_file_actions_addopen(&fa, 2, "/dev/null", O_WRONLY, 0) }
    var argv = cmd.map { strdup($0) } as [UnsafeMutablePointer<CChar>?]; argv.append(nil)
    var pid: pid_t = 0
    let rc = posix_spawnp(&pid, cmd[0], &fa, nil, argv, environ)
    argv.forEach { free($0) }
    if rc != 0 { die("cannot run \(cmd[0]): \(String(cString: strerror(rc)))") }
    return pid
}
typealias Sample = [(String, Double)]

func runOnce(_ cmd: [String], allowFail: Bool) -> Sample {
    let t0 = now(); let pid = spawn(cmd)
    var si = siginfo_t(); waitid(P_PID, id_t(pid), &si, WEXITED | WNOWAIT)
    let wall = now() - t0; let u = usage(pid) ?? Usage()
    var st: Int32 = 0; var ru = rusage(); wait4(pid, &st, 0, &ru)
    if st != 0 && !allowFail { die("command failed (status \(st)): \(cmd.joined(separator: " "))\nrerun with PSTAT_STDERR=1 to see why, or --allow-fail") }
    let tree = Double(ru.ru_utime.tv_sec + ru.ru_stime.tv_sec) * 1e3 + Double(ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) / 1e3
    return [("wall ms", wall), ("cpu ms (with reaped children)", tree), ("instructions M", u.instr), ("peak footprint MB", u.peakMB),
            ("energy mJ", u.energymJ), ("disk read MB", u.readMB), ("disk write MB", u.writeMB)]
}
func sum(_ pids: [pid_t]) -> Usage {
    pids.compactMap(usage).reduce(into: Usage()) { a, u in
        a.cpuMs += u.cpuMs; a.instr += u.instr; a.footMB += u.footMB; a.peakMB += u.peakMB; a.idleWk += u.idleWk
        a.intWk += u.intWk; a.energymJ += u.energymJ; a.readMB += u.readMB; a.writeMB += u.writeMB }
}
func idle(_ roots: [pid_t], _ secs: Double) -> Sample {
    let pids = Array(Set(roots.flatMap { [$0] + children($0) }))
    let a = sum(pids), t0 = now(); usleep(UInt32(secs * 1e6)); let b = sum(pids), dt = (now() - t0) / 1e3
    return [("idle cpu %", (b.cpuMs - a.cpuMs) / dt / 10), ("idle instructions M/s", (b.instr - a.instr) / dt),
            ("idle wakeups/s", (b.idleWk - a.idleWk) / dt), ("interrupt wakeups/s", (b.intWk - a.intWk) / dt),
            ("idle energy mW", (b.energymJ - a.energymJ) / dt), ("footprint MB", b.footMB), ("processes", Double(pids.count))]
}
func hasWindow(_ pid: pid_t, anyLayer: Bool) -> Bool {
    guard let l = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else { return false }
    return l.contains { w in
        guard (w[kCGWindowOwnerPID as String] as? Int32) == pid else { return false }
        if anyLayer { return true }
        guard (w[kCGWindowLayer as String] as? Int) == 0, (w[kCGWindowAlpha as String] as? Double ?? 0) > 0, let b = w[kCGWindowBounds as String] as? [String: Double] else { return false }
        return (b["Width"] ?? 0) > 80 && (b["Height"] ?? 0) > 80
    }
}
func launchOnce(_ cmd: [String], secs: Double, anyLayer: Bool) -> Sample {
    let t0 = now(); let pid = spawn(cmd); var first = -1.0
    while now() - t0 < 30_000 {
        if hasWindow(pid, anyLayer: anyLayer) { first = now() - t0; break }
        if waitpid(pid, nil, WNOHANG) == pid { die("app exited before showing a window (single-instance app already running?)") }
        usleep(2000)
    }
    if first < 0 { kill(pid, SIGTERM); waitpid(pid, nil, 0); die("no window within 30 s; menu bar app? try --any-layer") }
    let atWin = sum([pid] + children(pid)); usleep(3_000_000); let settled = sum([pid] + children(pid))
    let id = idle([pid], secs)
    kill(pid, SIGTERM); let t1 = now()
    while waitpid(pid, nil, WNOHANG) == 0 { if now() - t1 > 5000 { kill(pid, SIGKILL) }; usleep(20000) }
    usleep(500_000)
    return [("first window ms", first), ("cpu ms to first window", atWin.cpuMs), ("cpu ms to 3 s after", settled.cpuMs), ("instructions M to 3 s after", settled.instr),
            ("energy mJ to 3 s after", settled.energymJ), ("peak footprint MB", settled.peakMB)] + id
}
func q(_ v: [Double], _ p: Double) -> Double { let s = v.sorted(); let x = p * Double(s.count - 1); let i = Int(x); return i + 1 < s.count ? s[i] + (x - Double(i)) * (s[i + 1] - s[i]) : s[i] }
/// Two-sided exact Mann-Whitney rank-sum test, so small samples need no assumption about their distribution.
func rankSumP(_ x: [Double], _ y: [Double]) -> Double {
    let all = (x.map { ($0, true) } + y.map { ($0, false) }).sorted { $0.0 < $1.0 }, n = x.count, N = all.count
    var r = 0.0, i = 0
    while i < N { var j = i; while j < N && all[j].0 == all[i].0 { j += 1 }; for k in i..<j where all[k].1 { r += Double(i + j + 1) / 2 }; i = j }
    let top = N * (N + 1) / 2; var ways = [[Double]](repeating: [Double](repeating: 0, count: top + 1), count: n + 1); ways[0][0] = 1
    for v in 1...N { for c in stride(from: min(n, v), to: 0, by: -1) { for t in stride(from: top, through: v, by: -1) { ways[c][t] += ways[c - 1][t - v] } } }
    let mean = Double(n * (N + 1)) / 2, d = abs(r - mean); var tail = 0.0, total = 0.0
    for t in 0...top { total += ways[n][t]; if abs(Double(t) - mean) >= d - 1e-9 { tail += ways[n][t] } }
    return tail / total
}
func fmt(_ x: Double) -> String { abs(x) >= 100 ? String(format: "%.0f", x) : abs(x) >= 1 ? String(format: "%.2f", x) : String(format: "%.4f", x) }
func pad(_ s: String, _ n: Int) -> String { s.count >= n ? s : s + String(repeating: " ", count: n - s.count) }
func report(_ a: [Sample], _ b: [Sample]) {
    print(pad("metric (median ± IQR, n=\(a.count))", 38) + pad("A", 22) + (b.isEmpty ? "" : pad("B", 22) + "change"))
    for (k, name) in a[0].map({ $0.0 }).enumerated() {
        let x = a.map { $0[k].1 }, mx = q(x, 0.5), sx = q(x, 0.75) - q(x, 0.25)
        var line = pad(name, 38) + pad("\(fmt(mx)) ± \(fmt(sx))", 22)
        if !b.isEmpty {
            let y = b.map { $0[k].1 }, my = q(y, 0.5), sy = q(y, 0.75) - q(y, 0.25)
            let pct = mx == 0 ? "" : String(format: "%+.1f%%", (my - mx) / mx * 100)
            line += pad("\(fmt(my)) ± \(fmt(sy))", 22) + pct + (abs(my - mx) > max(sx, sy) && my != mx && abs(my - mx) >= 0.01 * abs(mx) && rankSumP(x, y) < 0.01 ? "  real" : "  within noise")
        }
        print(line)
    }
}
var args = Array(CommandLine.arguments.dropFirst())
guard let mode = args.first else { die("usage: pstat run|launch|idle ... (see the comment at the top of pstat.swift)") }
args.removeFirst()
let split = args.firstIndex(of: "--"); var opts = split.map { Array(args[..<$0]) } ?? args
func opt(_ n: String) -> Double? { guard let i = opts.firstIndex(of: n), i + 1 < opts.count else { return nil }; let v = Double(opts[i + 1]); opts.removeSubrange(i...(i + 1)); return v }
let secs = opt("-s"), n = Int(opt("-n") ?? (mode == "launch" ? 5 : 10)), warm = Int(opt("-w") ?? 1)
if mode == "idle" {
    let p = opts.compactMap { pid_t($0) }; if p.isEmpty { die("give at least one pid") }
    for (k, v) in idle(p, secs ?? 10) { print(pad(k, 38) + fmt(v)) }; exit(0)
}
guard let s = split else { die("missing --") }
let rest = Array(args[(s + 1)...]); let v = rest.firstIndex(of: "--vs")
let A = v.map { Array(rest[..<$0]) } ?? rest, B = v.map { Array(rest[($0 + 1)...]) } ?? []
let one: ([String]) -> Sample = { mode == "launch" ? launchOnce($0, secs: secs ?? 5, anyLayer: opts.contains("--any-layer")) : runOnce($0, allowFail: opts.contains("--allow-fail")) }
var ra: [Sample] = [], rb: [Sample] = []
for _ in 0..<warm { _ = one(A); if !B.isEmpty { _ = one(B) } }
for i in 0..<n {
    if i % 2 == 0 { ra.append(one(A)); if !B.isEmpty { rb.append(one(B)) } } else { if !B.isEmpty { rb.append(one(B)) }; ra.append(one(A)) }
}
report(ra, rb)
