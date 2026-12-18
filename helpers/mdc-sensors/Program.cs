// Lightweight .NET Framework 4.x sensor & fan-control helper replacing powershell.exe.
// Compiles with inbox C# 5 (csc.exe) with zero external runtime dependencies.
// Only motherboard controls matching the host-supplied profile catalog are eligible for writes.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using LibreHardwareMonitor.Hardware;

namespace MdcSensors
{
    internal sealed class CollectMode
    {
        public bool UiConnected;
        public bool GpuNeeded;
        public bool MemoryNeeded;

        public static CollectMode Full()
        {
            CollectMode m = new CollectMode();
            m.UiConnected = true;
            m.GpuNeeded = true;
            m.MemoryNeeded = true;
            return m;
        }

        public static bool TryParse(string text, out CollectMode mode)
        {
            mode = null;
            if (string.IsNullOrEmpty(text)) return false;
            Match m = Regex.Match(text, "^u=([01]),g=([01]),m=([01])$");
            if (!m.Success) return false;
            CollectMode parsed = new CollectMode();
            parsed.UiConnected = m.Groups[1].Value == "1";
            parsed.GpuNeeded = m.Groups[2].Value == "1";
            parsed.MemoryNeeded = m.Groups[3].Value == "1";
            mode = parsed;
            return true;
        }
    }

    internal sealed class FanProfile
    {
        public string[] Models;
        public string Chip;
        public string Device;
        public string[] Headers;
        public HashSet<int> Controls;
        public bool Named;
        public double? FailedVcore;

        public bool MatchesModel(string model)
        {
            if (string.IsNullOrEmpty(model)) return false;
            string trimmed = model.Trim();
            for (int i = 0; i < Models.Length; i++)
            {
                if (string.Equals(trimmed, Models[i], StringComparison.OrdinalIgnoreCase))
                    return true;
            }
            return false;
        }
    }

    internal sealed class ChannelEntry
    {
        public string Chip;
        public string Id;
        public string Name;
        public string Unit;
        public double Value;
    }

    internal sealed class SampleReport
    {
        public bool Elevated;
        public double? CpuPackageC;
        public string Motherboard = string.Empty;
        public List<ChannelEntry> Channels = new List<ChannelEntry>();
        public List<int> Controls = new List<int>();
        public List<KeyValuePair<int, double>> FanPwms = new List<KeyValuePair<int, double>>();
        public int[] Applied;
        public List<int[]> AppliedFans = new List<int[]>();
        public string ControlError;

        // Tracked during ReadSample so invalid-board detection still works when
        // display-only Voltage channels are omitted in headless fan-control mode.
        internal int ProfileRpmCount;
        internal int ProfileNonZeroRpmCount;
        internal double? ProfileVcore;
    }

    internal static class JsonWriter
    {
        public static string Serialize(SampleReport r)
        {
            StringBuilder sb = new StringBuilder(1024);
            sb.Append("{\"elevated\":");
            sb.Append(r.Elevated ? "true" : "false");
            sb.Append(",\"cpu_package_c\":");
            AppendNullableNumber(sb, r.CpuPackageC);
            sb.Append(",\"motherboard\":");
            AppendString(sb, r.Motherboard ?? string.Empty);
            sb.Append(",\"channels\":[");
            for (int i = 0; i < r.Channels.Count; i++)
            {
                if (i > 0) sb.Append(',');
                ChannelEntry c = r.Channels[i];
                sb.Append("{\"chip\":");
                AppendString(sb, c.Chip ?? string.Empty);
                sb.Append(",\"id\":");
                AppendString(sb, c.Id ?? string.Empty);
                sb.Append(",\"name\":");
                AppendString(sb, c.Name ?? string.Empty);
                sb.Append(",\"unit\":");
                AppendString(sb, c.Unit ?? string.Empty);
                sb.Append(",\"value\":");
                sb.Append(c.Value.ToString("R", CultureInfo.InvariantCulture));
                sb.Append('}');
            }
            sb.Append("],\"controls\":[");
            for (int i = 0; i < r.Controls.Count; i++)
            {
                if (i > 0) sb.Append(',');
                sb.Append(r.Controls[i].ToString(CultureInfo.InvariantCulture));
            }
            sb.Append("],\"fan_pwms\":[");
            for (int i = 0; i < r.FanPwms.Count; i++)
            {
                if (i > 0) sb.Append(',');
                sb.Append('[');
                sb.Append(r.FanPwms[i].Key.ToString(CultureInfo.InvariantCulture));
                sb.Append(',');
                sb.Append(r.FanPwms[i].Value.ToString("R", CultureInfo.InvariantCulture));
                sb.Append(']');
            }
            sb.Append("],\"applied\":");
            if (r.Applied == null)
            {
                sb.Append("null");
            }
            else
            {
                sb.Append('[');
                sb.Append(r.Applied[0].ToString(CultureInfo.InvariantCulture));
                sb.Append(',');
                sb.Append(r.Applied[1].ToString(CultureInfo.InvariantCulture));
                sb.Append(']');
            }
            sb.Append(",\"applied_fans\":[");
            for (int i = 0; i < r.AppliedFans.Count; i++)
            {
                if (i > 0) sb.Append(',');
                sb.Append('[');
                sb.Append(r.AppliedFans[i][0].ToString(CultureInfo.InvariantCulture));
                sb.Append(',');
                sb.Append(r.AppliedFans[i][1].ToString(CultureInfo.InvariantCulture));
                sb.Append(']');
            }
            sb.Append("],\"control_error\":");
            if (r.ControlError == null) sb.Append("null");
            else AppendString(sb, r.ControlError);
            sb.Append('}');
            return sb.ToString();
        }

        private static void AppendNullableNumber(StringBuilder sb, double? value)
        {
            if (!value.HasValue || double.IsNaN(value.Value) || double.IsInfinity(value.Value))
                sb.Append("null");
            else
                sb.Append(value.Value.ToString("R", CultureInfo.InvariantCulture));
        }

        private static void AppendString(StringBuilder sb, string value)
        {
            sb.Append('"');
            for (int i = 0; i < value.Length; i++)
            {
                char ch = value[i];
                switch (ch)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\b': sb.Append("\\b"); break;
                    case '\f': sb.Append("\\f"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (ch < 0x20)
                        {
                            sb.Append("\\u");
                            sb.Append(((int)ch).ToString("x4", CultureInfo.InvariantCulture));
                        }
                        else
                        {
                            sb.Append(ch);
                        }
                        break;
                }
            }
            sb.Append('"');
        }
    }

    internal static class Protocol
    {
        private static readonly Regex FanRequestRegex =
            new Regex(@"^(255,0|[0-9]{1,3},[0-9]{1,3}(;[0-9]{1,3},[0-9]{1,3})*)$", RegexOptions.Compiled);

        public static bool TryParseLine(string line, ref CollectMode mode, out Dictionary<int, int> desired)
        {
            desired = null;
            if (string.IsNullOrEmpty(line)) return false;

            string fanPart = line;
            CollectMode nextMode = mode;
            int sep = line.IndexOf('|');
            if (sep >= 0)
            {
                fanPart = line.Substring(0, sep);
                string modePart = line.Substring(sep + 1);
                CollectMode parsedMode;
                if (!CollectMode.TryParse(modePart, out parsedMode)) return false;
                nextMode = parsedMode;
            }

            if (!FanRequestRegex.IsMatch(fanPart)) return false;

            Dictionary<int, int> map = new Dictionary<int, int>();
            if (fanPart != "255,0")
            {
                string[] parts = fanPart.Split(';');
                for (int i = 0; i < parts.Length; i++)
                {
                    int comma = parts[i].IndexOf(',');
                    int idx = int.Parse(parts[i].Substring(0, comma), CultureInfo.InvariantCulture);
                    int duty = int.Parse(parts[i].Substring(comma + 1), CultureInfo.InvariantCulture);
                    map[idx] = duty;
                }
            }
            mode = nextMode;
            desired = map;
            return true;
        }
    }

    internal static class CollectorCore
    {
        private const long MemoryPollIntervalMs = 4000;

        public static List<FanProfile> ParseProfiles(string json)
        {
            List<FanProfile> list = new List<FanProfile>();
            if (string.IsNullOrEmpty(json)) return list;
            JavaScriptSerializer serializer = new JavaScriptSerializer();
            serializer.MaxJsonLength = int.MaxValue;
            IList raw = serializer.DeserializeObject(json) as IList;
            if (raw == null) return list;
            for (int i = 0; i < raw.Count; i++)
            {
                IDictionary<string, object> obj = raw[i] as IDictionary<string, object>;
                if (obj == null) continue;
                FanProfile p = new FanProfile();
                p.Models = ToStringArray(obj["models"]);
                p.Chip = obj["chip"] as string ?? string.Empty;
                p.Device = obj["device"] as string ?? string.Empty;
                p.Headers = ToStringArray(obj["headers"]);
                p.Controls = ToIntSet(obj["controls"]);
                p.Named = obj.ContainsKey("named") && Convert.ToBoolean(obj["named"], CultureInfo.InvariantCulture);
                if (obj.ContainsKey("failed_vcore") && obj["failed_vcore"] != null)
                {
                    p.FailedVcore = Convert.ToDouble(obj["failed_vcore"], CultureInfo.InvariantCulture);
                }
                list.Add(p);
            }
            return list;
        }

        private static string[] ToStringArray(object obj)
        {
            IList arr = obj as IList;
            if (arr == null) return new string[0];
            string[] res = new string[arr.Count];
            for (int i = 0; i < arr.Count; i++) res[i] = arr[i] as string;
            return res;
        }

        private static HashSet<int> ToIntSet(object obj)
        {
            HashSet<int> set = new HashSet<int>();
            IList arr = obj as IList;
            if (arr == null) return set;
            for (int i = 0; i < arr.Count; i++)
            {
                if (arr[i] != null) set.Add(Convert.ToInt32(arr[i], CultureInfo.InvariantCulture));
            }
            return set;
        }

        public static FanProfile FindProfile(List<FanProfile> profiles, string model)
        {
            for (int i = 0; i < profiles.Count; i++)
            {
                if (profiles[i].MatchesModel(model)) return profiles[i];
            }
            return null;
        }

        private static string SensorUnit(SensorType type)
        {
            switch (type)
            {
                case SensorType.Temperature: return "C";
                case SensorType.Fan: return "RPM";
                case SensorType.Voltage: return "V";
                case SensorType.Clock: return "MHz";
                case SensorType.Load: return "%";
                default: return null;
            }
        }

        private static void AddChannel(List<ChannelEntry> list, IHardware chip, ISensor sensor, string overrideName)
        {
            string unit = SensorUnit(sensor.SensorType);
            float? raw = sensor.Value;
            if (unit == null || !raw.HasValue) return;
            float val = raw.Value;
            if (float.IsNaN(val) || float.IsInfinity(val)) return;
            ChannelEntry entry = new ChannelEntry();
            entry.Chip = chip.Name ?? string.Empty;
            entry.Id = sensor.Identifier != null ? sensor.Identifier.ToString() : string.Empty;
            entry.Name = overrideName ?? sensor.Name ?? string.Empty;
            entry.Unit = unit;
            entry.Value = val;
            list.Add(entry);
        }

        private static bool IsGpuHardware(HardwareType type)
        {
            return type == HardwareType.GpuNvidia || type == HardwareType.GpuAmd || type == HardwareType.GpuIntel;
        }

        private static bool IsNonNegativeCanonicalInt(string s, out int value)
        {
            value = 0;
            if (string.IsNullOrEmpty(s)) return false;
            if (s.Length > 1 && s[0] == '0') return false;
            for (int i = 0; i < s.Length; i++)
            {
                if (s[i] < '0' || s[i] > '9') return false;
            }
            return int.TryParse(s, NumberStyles.None, CultureInfo.InvariantCulture, out value);
        }

        public sealed class MemoryCache
        {
            public bool Valid;
            public long LastPollMs;
            public List<ChannelEntry> Channels = new List<ChannelEntry>();

            public void Clear()
            {
                Valid = false;
                LastPollMs = 0;
                Channels.Clear();
            }
        }

        public static SampleReport ReadSample(
            IList<IHardware> hardwareList,
            bool elevated,
            List<FanProfile> profiles,
            CollectMode mode,
            long nowMs,
            MemoryCache memoryCache,
            Dictionary<int, IControl> controls)
        {
            controls.Clear();
            SampleReport report = new SampleReport();
            report.Elevated = elevated;

            if (!mode.MemoryNeeded)
            {
                memoryCache.Clear();
            }

            bool pollMemoryNow = mode.MemoryNeeded && (!memoryCache.Valid || (nowMs - memoryCache.LastPollMs) >= MemoryPollIntervalMs);
            List<ChannelEntry> freshMemory = pollMemoryNow ? new List<ChannelEntry>() : null;
            int dimm = 0;

            for (int h = 0; h < hardwareList.Count; h++)
            {
                IHardware hw = hardwareList[h];
                HardwareType hwType = hw.HardwareType;

                if (hwType == HardwareType.Memory)
                {
                    if (!mode.MemoryNeeded) continue;
                    if (pollMemoryNow)
                    {
                        try { hw.Update(); } catch { continue; }
                        ISensor[] sensors = hw.Sensors;
                        if (sensors != null)
                        {
                            for (int s = 0; s < sensors.Length; s++)
                            {
                                if (sensors[s].SensorType == SensorType.Temperature)
                                {
                                    dimm++;
                                    AddChannel(freshMemory, hw, sensors[s], "DRAM #" + dimm.ToString(CultureInfo.InvariantCulture));
                                }
                            }
                        }
                    }
                    continue;
                }

                if (IsGpuHardware(hwType))
                {
                    if (!mode.GpuNeeded) continue;
                    try { hw.Update(); } catch { continue; }
                    ISensor[] sensors = hw.Sensors;
                    if (sensors != null)
                    {
                        for (int s = 0; s < sensors.Length; s++)
                        {
                            ISensor sensor = sensors[s];
                            if (!mode.UiConnected)
                            {
                                if (sensor.SensorType == SensorType.Temperature && sensor.Name == "GPU Core")
                                {
                                    AddChannel(report.Channels, hw, sensor, null);
                                }
                            }
                            else
                            {
                                SensorType st = sensor.SensorType;
                                if (st == SensorType.Clock || st == SensorType.Temperature ||
                                    st == SensorType.Fan || st == SensorType.Voltage ||
                                    (st == SensorType.Load && (sensor.Name == "GPU Core" || sensor.Name == "D3D 3D")))
                                {
                                    AddChannel(report.Channels, hw, sensor, null);
                                }
                            }
                        }
                    }
                    continue;
                }

                hw.Update();

                if (hwType == HardwareType.Cpu)
                {
                    ISensor[] sensors = hw.Sensors;
                    if (sensors != null)
                    {
                        for (int s = 0; s < sensors.Length; s++)
                        {
                            ISensor sensor = sensors[s];
                            SensorType st = sensor.SensorType;
                            string name = sensor.Name;
                            if (st == SensorType.Temperature &&
                                (name == "CPU Package" || name == "Core (Tctl/Tdie)" ||
                                 name == "Core (Tctl)" || name == "Core (Tdie)"))
                            {
                                // LHM reports Zen control/die temperatures separately on offset CPUs.
                                // Use the hottest valid package/control reading, never individual CCDs.
                                float? val = sensor.Value;
                                if (val.HasValue && val.Value > 0f && val.Value < 120f &&
                                    (!report.CpuPackageC.HasValue || val.Value > report.CpuPackageC.Value))
                                {
                                    report.CpuPackageC = val.Value;
                                }
                            }
                            else if (mode.UiConnected &&
                                     (st == SensorType.Clock || st == SensorType.Voltage ||
                                      (st == SensorType.Temperature && (name == "Core Average" || name == "CPU Core"))))
                            {
                                AddChannel(report.Channels, hw, sensor, null);
                            }
                        }
                    }
                    continue;
                }

                if (hwType != HardwareType.Motherboard) continue;

                report.Motherboard = hw.Name ?? string.Empty;
                FanProfile profile = FindProfile(profiles, report.Motherboard);
                string controlPrefix = profile != null ? profile.Device + "/control/" : null;

                IHardware[] subHardware = hw.SubHardware;
                if (subHardware == null) continue;
                for (int c = 0; c < subHardware.Length; c++)
                {
                    IHardware chip = subHardware[c];
                    chip.Update();
                    bool isProfileChip = profile != null && string.Equals(chip.Name, profile.Chip, StringComparison.Ordinal);
                    ISensor[] sensors = chip.Sensors;
                    if (sensors == null) continue;
                    for (int s = 0; s < sensors.Length; s++)
                    {
                        ISensor sensor = sensors[s];
                        SensorType st = sensor.SensorType;

                        if (isProfileChip && st == SensorType.Control)
                        {
                            string sid = sensor.Identifier != null ? sensor.Identifier.ToString() : string.Empty;
                            if (sid.StartsWith(controlPrefix, StringComparison.Ordinal))
                            {
                                string suffix = sid.Substring(controlPrefix.Length);
                                int idx;
                                if (IsNonNegativeCanonicalInt(suffix, out idx) &&
                                    idx < profile.Headers.Length &&
                                    (!profile.Named || sensor.Name == profile.Headers[idx]))
                                {
                                    float? val = sensor.Value;
                                    if (val.HasValue && !float.IsNaN(val.Value) && !float.IsInfinity(val.Value))
                                    {
                                        report.FanPwms.Add(new KeyValuePair<int, double>(idx, val.Value));
                                    }
                                    if (sensor.Control != null &&
                                        !string.IsNullOrEmpty(profile.Headers[idx]) &&
                                        profile.Controls.Contains(idx))
                                    {
                                        // An ambiguous endpoint is never eligible for a write.
                                        if (controls.ContainsKey(idx))
                                        {
                                            controls[idx] = null;
                                            report.Controls.RemoveAll(delegate(int existing) { return existing == idx; });
                                        }
                                        else
                                        {
                                            controls[idx] = sensor.Control;
                                            report.Controls.Add(idx);
                                        }
                                    }
                                }
                            }
                        }

                        if (isProfileChip)
                        {
                            float? val = sensor.Value;
                            if (val.HasValue && !float.IsNaN(val.Value) && !float.IsInfinity(val.Value))
                            {
                                if (st == SensorType.Fan)
                                {
                                    report.ProfileRpmCount++;
                                    if (val.Value != 0f) report.ProfileNonZeroRpmCount++;
                                }
                                else if (st == SensorType.Voltage && sensor.Name == "Vcore")
                                {
                                    report.ProfileVcore = val.Value;
                                }
                            }
                        }

                        if (mode.UiConnected)
                        {
                            if (st == SensorType.Temperature || st == SensorType.Fan ||
                                st == SensorType.Voltage || st == SensorType.Clock)
                            {
                                AddChannel(report.Channels, chip, sensor, null);
                            }
                        }
                        else
                        {
                            // Headless mode only needs SuperIO fans and temperatures for fan curves.
                            if (st == SensorType.Temperature || st == SensorType.Fan)
                            {
                                AddChannel(report.Channels, chip, sensor, null);
                            }
                        }
                    }
                }
            }

            if (mode.MemoryNeeded)
            {
                if (pollMemoryNow)
                {
                    memoryCache.Channels = freshMemory;
                    memoryCache.LastPollMs = nowMs;
                    memoryCache.Valid = true;
                }
                for (int i = 0; i < memoryCache.Channels.Count; i++)
                {
                    report.Channels.Add(memoryCache.Channels[i]);
                }
            }

            return report;
        }

        public static bool IsInvalidBoardSample(SampleReport sample, List<FanProfile> profiles)
        {
            FanProfile p = FindProfile(profiles, sample.Motherboard);
            if (p == null || !p.FailedVcore.HasValue) return false;
            if (sample.ProfileRpmCount != p.Headers.Length || sample.ProfileNonZeroRpmCount != 0) return false;
            return sample.ProfileVcore.HasValue && Math.Abs(sample.ProfileVcore.Value - p.FailedVcore.Value) < 0.001;
        }

        public static void StripFailedBoardChip(SampleReport sample, List<FanProfile> profiles)
        {
            FanProfile p = FindProfile(profiles, sample.Motherboard);
            if (p != null)
            {
                string badChip = p.Chip;
                sample.Channels.RemoveAll(delegate(ChannelEntry ch)
                {
                    return string.Equals(ch.Chip, badChip, StringComparison.Ordinal);
                });
            }
            sample.Controls.Clear();
            sample.FanPwms.Clear();
        }

        public static void ResetOwnedControls(Dictionary<int, IControl> owned)
        {
            foreach (IControl c in owned.Values)
            {
                try { c.SetDefault(); } catch { }
            }
            owned.Clear();
        }

        public static void ApplyFanCommand(
            SampleReport sample,
            List<FanProfile> profiles,
            Dictionary<int, IControl> controls,
            Dictionary<int, IControl> owned,
            Dictionary<int, int> desired)
        {
            List<int> ownedKeys = new List<int>(owned.Keys);
            for (int i = 0; i < ownedKeys.Count; i++)
            {
                int k = ownedKeys[i];
                if (!desired.ContainsKey(k))
                {
                    try { owned[k].SetDefault(); } catch { }
                    owned.Remove(k);
                }
            }

            if (desired.Count == 0) return;

            FanProfile p = FindProfile(profiles, sample.Motherboard);
            double? temp = sample.CpuPackageC;
            List<int> indices = new List<int>(desired.Keys);
            indices.Sort();

            for (int i = 0; i < indices.Count; i++)
            {
                int index = indices[i];
                int duty = desired[index];
                IControl ctrl = null;
                controls.TryGetValue(index, out ctrl);

                ChannelEntry matchedRpm = null;
                int rpmMatches = 0;
                if (p != null)
                {
                    string expectedFanId = p.Device + "/fan/" + index.ToString(CultureInfo.InvariantCulture);
                    for (int j = 0; j < sample.Channels.Count; j++)
                    {
                        ChannelEntry ch = sample.Channels[j];
                        if (string.Equals(ch.Chip, p.Chip, StringComparison.Ordinal) &&
                            ch.Unit == "RPM" &&
                            string.Equals(ch.Id, expectedFanId, StringComparison.Ordinal))
                        {
                            matchedRpm = ch;
                            rpmMatches++;
                        }
                    }
                }

                bool valid = sample.Elevated
                    && p != null
                    && p.Controls.Contains(index)
                    && sample.Controls.Contains(index)
                    && ctrl != null
                    && rpmMatches == 1
                    && matchedRpm.Value > 0.0
                    && (!p.Named || matchedRpm.Name == p.Headers[index])
                    && temp.HasValue && temp.Value > 0.0 && temp.Value < 120.0
                    && duty >= 0 && duty <= 100
                    && ctrl.MaxSoftwareValue >= 100f;

                if (!valid)
                {
                    if (owned.ContainsKey(index))
                    {
                        try { owned[index].SetDefault(); } catch { }
                        owned.Remove(index);
                    }
                    sample.ControlError = "Fan feedback or control unavailable";
                }
                else
                {
                    double target = Math.Max((double)duty, (double)ctrl.MinSoftwareValue);
                    if (temp.Value >= 85.0) target = 100.0;
                    else if (temp.Value >= 75.0) target = Math.Max(75.0, target);
                    owned[index] = ctrl;
                    ctrl.SetSoftware((float)target);
                    sample.AppliedFans.Add(new int[] { index, (int)target });
                }
            }

            if (sample.AppliedFans.Count > 0)
            {
                sample.Applied = sample.AppliedFans[0];
            }
        }
    }

    internal static class Runner
    {
        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void VerifyLhmType()
        {
            Type t = typeof(Computer);
            if (t == null) throw new InvalidOperationException("Failed to resolve LibreHardwareMonitor.Hardware.Computer");
        }

        internal static string ReadHeartbeatLine(StreamReader reader, int timeoutMs)
        {
            Task<string> next = reader.ReadLineAsync();
            if (!next.Wait(timeoutMs)) return null;
            return next.Result;
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void RunCollector(bool watchMode, CollectMode initialMode, string profilesJson)
        {
            List<FanProfile> profiles = CollectorCore.ParseProfiles(profilesJson);
            WindowsPrincipal principal = new WindowsPrincipal(WindowsIdentity.GetCurrent());
            bool elevated = principal.IsInRole(WindowsBuiltInRole.Administrator);

            Computer computer = new Computer();
            computer.IsCpuEnabled = true;
            computer.IsMotherboardEnabled = true;

            Dictionary<int, IControl> controls = new Dictionary<int, IControl>();
            Dictionary<int, IControl> owned = new Dictionary<int, IControl>();
            CollectorCore.MemoryCache memoryCache = new CollectorCore.MemoryCache();
            Stopwatch clock = Stopwatch.StartNew();

            CollectMode mode = initialMode;
            Dictionary<int, int> desired = new Dictionary<int, int>();
            bool gpuEnabled = false;
            bool memoryEnabled = false;
            // Use an unwrapped StreamReader over OpenStandardInput(): Console.In is a SyncTextReader
            // in .NET Framework whose ReadLineAsync() blocks synchronously and defeats Wait(timeout).
            // Leave undisposed on timeout so exiting after SetDefault() never blocks on pending ReadFile.
            StreamReader reader = new StreamReader(Console.OpenStandardInput());

            try
            {
                computer.Open();
                SyncOptionalHardware(computer, mode, ref gpuEnabled, ref memoryEnabled, memoryCache);

                while (true)
                {
                    SampleReport sample = CollectorCore.ReadSample(
                        computer.Hardware, elevated, profiles, mode, clock.ElapsedMilliseconds, memoryCache, controls);

                    if (CollectorCore.IsInvalidBoardSample(sample, profiles))
                    {
                        CollectorCore.ResetOwnedControls(owned);
                        computer.IsMotherboardEnabled = false;
                        computer.IsMotherboardEnabled = true;
                        sample = CollectorCore.ReadSample(
                            computer.Hardware, elevated, profiles, mode, clock.ElapsedMilliseconds, memoryCache, controls);
                        if (CollectorCore.IsInvalidBoardSample(sample, profiles))
                        {
                            CollectorCore.StripFailedBoardChip(sample, profiles);
                        }
                    }

                    CollectorCore.ApplyFanCommand(sample, profiles, controls, owned, desired);
                    Console.WriteLine(JsonWriter.Serialize(sample));
                    Console.Out.Flush();

                    if (!watchMode) break;

                    // Stop driving the channels if the host stops sending its heartbeat.
                    string line = ReadHeartbeatLine(reader, 6000);
                    Dictionary<int, int> nextDesired;
                    if (!Protocol.TryParseLine(line, ref mode, out nextDesired)) break;
                    desired = nextDesired;
                    SyncOptionalHardware(computer, mode, ref gpuEnabled, ref memoryEnabled, memoryCache);
                }
            }
            finally
            {
                try { CollectorCore.ResetOwnedControls(owned); }
                finally { computer.Close(); }
            }
        }

        private static void SyncOptionalHardware(
            Computer computer,
            CollectMode mode,
            ref bool gpuEnabled,
            ref bool memoryEnabled,
            CollectorCore.MemoryCache memoryCache)
        {
            if (mode.GpuNeeded != gpuEnabled)
            {
                try
                {
                    computer.IsGpuEnabled = mode.GpuNeeded;
                    gpuEnabled = mode.GpuNeeded;
                }
                catch { }
            }
            if (mode.MemoryNeeded != memoryEnabled)
            {
                if (!mode.MemoryNeeded) memoryCache.Clear();
                try
                {
                    computer.IsMemoryEnabled = mode.MemoryNeeded;
                    memoryEnabled = mode.MemoryNeeded;
                }
                catch { }
            }
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void RunSelfTest(string profilesJson)
        {
            SelfTests.Run(profilesJson);
        }
    }

    internal static class SelfTests
    {
        private sealed class FakeControl : IControl
        {
            private readonly int _slot;
            private readonly List<string> _log;
            public FakeControl(int slot, List<string> log) { _slot = slot; _log = log; }
            public Identifier Identifier { get { return new Identifier("ctrl", _slot.ToString(CultureInfo.InvariantCulture)); } }
            public ControlMode ControlMode { get { return ControlMode.Default; } }
            public float SoftwareValue { get { return 0f; } }
            public float MinSoftwareValue { get { return 0f; } }
            public float MaxSoftwareValue { get { return 100f; } }
            public ISensor Sensor { get { return null; } }
            public void SetDefault() { _log.Add("def:" + _slot.ToString(CultureInfo.InvariantCulture)); }
            public void SetSoftware(float value) { _log.Add("set:" + _slot.ToString(CultureInfo.InvariantCulture) + ":" + ((int)value).ToString(CultureInfo.InvariantCulture)); }
        }

        private sealed class FakeSensor : ISensor
        {
            public FakeSensor(SensorType type, string name, float? value, string id, IControl control)
            {
                SensorType = type;
                Name = name;
                Value = value;
                Identifier = new Identifier(id.TrimStart('/').Split('/'));
                Control = control;
            }
            public IHardware Hardware { get { return null; } }
            public SensorType SensorType { get; private set; }
            public Identifier Identifier { get; private set; }
            public string Name { get; set; }
            public int Index { get { return 0; } }
            public bool IsDefaultHidden { get { return false; } }
            public IReadOnlyList<IParameter> Parameters { get { return new IParameter[0]; } }
            public float? Value { get; set; }
            public float? Min { get { return null; } }
            public float? Max { get { return null; } }
            public IEnumerable<SensorValue> Values { get { return new SensorValue[0]; } }
            public TimeSpan ValuesTimeWindow { get; set; }
            public IControl Control { get; private set; }
            public void ResetMin() { }
            public void ResetMax() { }
            public void ClearValues() { }
            public void Accept(IVisitor visitor) { }
            public void Traverse(IVisitor visitor) { }
        }

        private sealed class FakeHardware : IHardware
        {
            public int UpdateCalls;
            public List<ISensor> SensorList = new List<ISensor>();
            public List<IHardware> SubList = new List<IHardware>();
            public FakeHardware(HardwareType type, string name)
            {
                HardwareType = type;
                Name = name;
                Identifier = new Identifier(type.ToString().ToLowerInvariant(), "0");
            }
            public HardwareType HardwareType { get; private set; }
            public Identifier Identifier { get; private set; }
            public string Name { get; set; }
            public IHardware Parent { get { return null; } }
            public IDictionary<string, string> Properties { get { return new Dictionary<string, string>(); } }
            public ISensor[] Sensors { get { return SensorList.ToArray(); } }
            public IHardware[] SubHardware { get { return SubList.ToArray(); } }
            public event SensorEventHandler SensorAdded { add { } remove { } }
            public event SensorEventHandler SensorRemoved { add { } remove { } }
            public void Update() { UpdateCalls++; }
            public string GetReport() { return string.Empty; }
            public void Accept(IVisitor visitor) { }
            public void Traverse(IVisitor visitor) { }
        }

        private static void Assert(bool cond, string message)
        {
            if (!cond) throw new InvalidOperationException("SelfTest failed: " + message);
        }

        public static void Run(string profilesJson)
        {
            List<FanProfile> profiles = CollectorCore.ParseProfiles(profilesJson);
            Dictionary<int, IControl> controls = new Dictionary<int, IControl>();
            CollectorCore.MemoryCache memCache = new CollectorCore.MemoryCache();

            // 1. Profile control matching, stale control clearing, cross-board isolation & AMD Tctl/Tdie.
            FakeHardware chip = new FakeHardware(HardwareType.SuperIO, "Nuvoton NCT6701D");
            for (int i = 0; i <= 6; i++)
                chip.SensorList.Add(new FakeSensor(SensorType.Control, "Fan #" + (i + 1), 30f + i, "/lpc/nct6701d/0/control/" + i, new FakeControl(i, new List<string>())));
            FakeHardware board = new FakeHardware(HardwareType.Motherboard, "tx gaming b860m wifi");
            board.SubList.Add(chip);
            List<IHardware> hw = new List<IHardware> { board };

            SampleReport r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(string.Join(",", r.Controls) == "0,1,2,3,6", "Unexpected TX controls");

            board.Name += " II";
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.Controls.Count == 0 && controls.Count == 0, "Stale controls survived");

            board.Name = "ASUS TX GAMING B860M WIFI";
            chip.Name = "Other";
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.Controls.Count == 0 && controls.Count == 0, "Wrong chip accepted");

            chip.Name = "Nuvoton NCT6798D";
            chip.SensorList.Clear();
            for (int i = 0; i <= 6; i++)
                chip.SensorList.Add(new FakeSensor(SensorType.Control, "Fan #" + (i + 1), 30f + i, "/lpc/nct6798d/0/control/" + i, new FakeControl(i, new List<string>())));
            board.Name = "tuf gaming b660m-plus wifi d4";
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(string.Join(",", r.Controls) == "0,1,3,4,5", "Unexpected B660M controls");

            board.Name = "ASUS TX GAMING B860M WIFI";
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.Controls.Count == 0 && controls.Count == 0, "Cross-board chip leak");

            FakeHardware cpu = new FakeHardware(HardwareType.Cpu, "CPU");
            FakeSensor tctl = new FakeSensor(SensorType.Temperature, "Core (Tctl/Tdie)", 52f, "/amdcpu/0/temperature/0", null);
            FakeSensor ccd = new FakeSensor(SensorType.Temperature, "CCD1 (Tdie)", 90f, "/amdcpu/0/temperature/1", null);
            cpu.SensorList.Add(tctl);
            cpu.SensorList.Add(ccd);
            board.Name = "Gigabyte B650 AORUS ELITE AX";
            chip.Name = "ITE IT8689E";
            chip.SensorList.Clear();
            chip.SensorList.Add(new FakeSensor(SensorType.Control, "CPU Fan", 40f, "/lpc/it8689e/0/control/0", new FakeControl(0, new List<string>())));
            chip.SensorList.Add(new FakeSensor(SensorType.Control, "Fan #2", 40f, "/lpc/it8689e/0/control/1", new FakeControl(1, new List<string>())));
            chip.SensorList.Add(new FakeSensor(SensorType.Control, "System Fan #2", 40f, "/lpc/it8689e/1/control/2", new FakeControl(2, new List<string>())));
            chip.SensorList.Add(new FakeSensor(SensorType.Control, "System Fan #4 / Pump", 40f, "/lpc/it8689e/0/control/4", new FakeControl(4, new List<string>())));
            hw = new List<IHardware> { cpu, board };
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.CpuPackageC == 52.0 && string.Join(",", r.Controls) == "0", "Wrong AMD profile");

            chip.SensorList.Add(chip.SensorList[0]);
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.Controls.Count == 0 && controls[0] == null, "Duplicate control accepted");

            tctl.Name = "Core (Tctl)";
            ccd.Name = "Core (Tdie)";
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.CpuPackageC == 90.0, "Offset temperature");
            ccd.Value = 30f;
            r = CollectorCore.ReadSample(hw, true, profiles, CollectMode.Full(), 0, memCache, controls);
            Assert(r.CpuPackageC == 52.0, "Missed higher Tctl");

            // 2. Multi-fan apply, release, thermal floor, and JSON output.
            memCache.Clear();
            List<string> log = new List<string>();
            Dictionary<int, IControl> owned = new Dictionary<int, IControl>();
            FakeHardware cpu2 = new FakeHardware(HardwareType.Cpu, "CPU");
            cpu2.SensorList.Add(new FakeSensor(SensorType.Temperature, "CPU Package", 42f, "/intelcpu/0/temperature/16", null));
            cpu2.SensorList.Add(new FakeSensor(SensorType.Clock, "CPU Core #1", 4500f, "/intelcpu/0/clock/0", null));
            FakeHardware chip2 = new FakeHardware(HardwareType.SuperIO, "Nuvoton NCT6701D");
            for (int i = 0; i <= 6; i++)
            {
                chip2.SensorList.Add(new FakeSensor(SensorType.Control, "Fan #" + (i + 1), 30f + i, "/lpc/nct6701d/0/control/" + i, new FakeControl(i, log)));
                chip2.SensorList.Add(new FakeSensor(SensorType.Fan, "Fan #" + (i + 1), 800f + i * 10f, "/lpc/nct6701d/0/fan/" + i, null));
            }
            chip2.SensorList.Add(new FakeSensor(SensorType.Temperature, "Temperature #2", 28f, "/lpc/nct6701d/0/temperature/2", null));
            chip2.SensorList.Add(new FakeSensor(SensorType.Voltage, "Vcore", 1.15f, "/lpc/nct6701d/0/voltage/0", null));
            FakeHardware board2 = new FakeHardware(HardwareType.Motherboard, "ASUS TX GAMING B860M WIFI");
            board2.SubList.Add(chip2);

            FakeHardware gpu = new FakeHardware(HardwareType.GpuAmd, "AMD GPU");
            gpu.SensorList.Add(new FakeSensor(SensorType.Temperature, "GPU Core", 64f, "/gpu-amd/0/temperature/0", null));
            gpu.SensorList.Add(new FakeSensor(SensorType.Load, "D3D 3D", 85f, "/gpu-amd/0/load/0", null));

            FakeHardware mem = new FakeHardware(HardwareType.Memory, "DIMM");
            FakeSensor dramTemp = new FakeSensor(SensorType.Temperature, "DIMM Temp", 38f, "/ram/0/temperature/0", null);
            mem.SensorList.Add(dramTemp);

            List<IHardware> fullHw = new List<IHardware> { cpu2, board2, gpu, mem };

            CollectMode mode = CollectMode.Full();
            string[] lines = new string[] { "0,5;1,35;2,20;6,80|u=1,g=1,m=1", "1,50|u=0,g=0,m=0", "255,0|u=0,g=1,m=0" };
            for (int k = 0; k < lines.Length; k++)
            {
                Dictionary<int, int> desired;
                Assert(Protocol.TryParseLine(lines[k], ref mode, out desired), "Failed to parse valid line");
                SampleReport sample = CollectorCore.ReadSample(fullHw, true, profiles, mode, k * 1000, memCache, controls);
                CollectorCore.ApplyFanCommand(sample, profiles, controls, owned, desired);
                string json = JsonWriter.Serialize(sample);
                Assert(json.StartsWith("{") && json.EndsWith("}"), "Invalid JSON framing");
                Console.WriteLine(json);
                if (k == 0)
                {
                    Assert(sample.AppliedFans.Count == 4, "Expected 4 applied fans");
                    Assert(mem.UpdateCalls == 1 && gpu.UpdateCalls == 1, "UI mode must poll GPU and Memory");
                }
                else if (k == 1)
                {
                    Assert(sample.AppliedFans.Count == 1 && sample.AppliedFans[0][0] == 1 && sample.AppliedFans[0][1] == 50, "Expected only slot 1");
                    Assert(mem.UpdateCalls == 1 && gpu.UpdateCalls == 1, "Headless u=0,g=0,m=0 must skip GPU and Memory updates");
                    // Display-only Voltage and CPU Clock channels must be omitted in headless mode.
                    for (int c = 0; c < sample.Channels.Count; c++)
                    {
                        Assert(sample.Channels[c].Unit != "V" && sample.Channels[c].Unit != "MHz", "Display channel leaked in headless mode");
                    }
                }
                else if (k == 2)
                {
                    Assert(sample.AppliedFans.Count == 0, "Expected automatic release");
                    Assert(gpu.UpdateCalls == 2 && mem.UpdateCalls == 1, "Headless g=1,m=0 must poll GPU only");
                    bool hasGpuCore = false;
                    for (int c = 0; c < sample.Channels.Count; c++)
                    {
                        if (sample.Channels[c].Name == "GPU Core" && sample.Channels[c].Unit == "C") hasGpuCore = true;
                        Assert(sample.Channels[c].Name != "D3D 3D", "D3D Load leaked in headless GPU mode");
                    }
                    Assert(hasGpuCore, "Missing GPU Core in headless g=1 mode");
                }
            }
            string joinedLog = string.Join(",", log);
            Assert(joinedLog.Contains("set:0:5,set:1:35,set:2:20,set:6:80"), "Missing initial sets");
            Assert(joinedLog.Contains("def:0") && joinedLog.Contains("def:2") && joinedLog.Contains("def:6") && joinedLog.EndsWith("def:1"), "Missing releases");

            // 3. Memory 4-second throttling when UI is connected.
            memCache.Clear();
            mem.UpdateCalls = 0;
            SampleReport m0 = CollectorCore.ReadSample(fullHw, true, profiles, CollectMode.Full(), 10000, memCache, controls);
            Assert(mem.UpdateCalls == 1 && HasDramTemp(m0, 38.0), "First UI tick should poll memory");
            dramTemp.Value = 41f;
            SampleReport m1 = CollectorCore.ReadSample(fullHw, true, profiles, CollectMode.Full(), 12000, memCache, controls);
            Assert(mem.UpdateCalls == 1 && HasDramTemp(m1, 38.0), "2s tick should reuse cached memory temp");
            SampleReport m2 = CollectorCore.ReadSample(fullHw, true, profiles, CollectMode.Full(), 14500, memCache, controls);
            Assert(mem.UpdateCalls == 2 && HasDramTemp(m2, 41.0), "4.5s tick should refresh memory temp");

            // 4. Invalid protocol lines must be rejected.
            Dictionary<int, int> bad;
            CollectMode mTmp = CollectMode.Full();
            Assert(!Protocol.TryParseLine("0,5|u=2,g=0,m=0", ref mTmp, out bad), "Invalid mode accepted");
            Assert(!Protocol.TryParseLine("bad", ref mTmp, out bad), "Garbage accepted");
        }

        private static bool HasDramTemp(SampleReport r, double expected)
        {
            for (int i = 0; i < r.Channels.Count; i++)
            {
                if (r.Channels[i].Name == "DRAM #1" && Math.Abs(r.Channels[i].Value - expected) < 0.01)
                    return true;
            }
            return false;
        }
    }

    internal static class Program
    {
        private static readonly Dictionary<string, Assembly> LoadedAssemblies =
            new Dictionary<string, Assembly>(StringComparer.OrdinalIgnoreCase);

        private static int Main(string[] args)
        {
            Console.OutputEncoding = new UTF8Encoding(false);
            try
            {
                int watchdogTestMs;
                if (TryGetFlagInt(args, "--test-watchdog", out watchdogTestMs))
                {
                    StreamReader reader = new StreamReader(Console.OpenStandardInput());
                    Console.WriteLine("READY");
                    Console.Out.Flush();
                    string line = Runner.ReadHeartbeatLine(reader, watchdogTestMs);
                    Console.WriteLine(line == null ? "TIMEOUT" : "LINE:" + line);
                    Console.Out.Flush();
                    return 0;
                }

                bool verifyOnly = HasFlag(args, "--verify-loader");
                bool selfTest = HasFlag(args, "--self-test");
                bool forceOnce = HasFlag(args, "--once");

                string libsEnv = Environment.GetEnvironmentVariable("MDC_SENSOR_LIBS");
                string dir = !string.IsNullOrEmpty(libsEnv) ? libsEnv : "vendor/LibreHardwareMonitor/libs";
                if (dir.StartsWith(@"\\?\", StringComparison.Ordinal) && dir.Length >= 6 && dir[5] == ':')
                {
                    dir = dir.Substring(4);
                }
                if (!Directory.Exists(dir))
                {
                    throw new InvalidOperationException(
                        "Missing LibreHardwareMonitor libraries. Run from the workspace root or repair the installation.");
                }
                string fullDir = Path.GetFullPath(dir);

                string manifestJson = Environment.GetEnvironmentVariable("MDC_SENSOR_MANIFEST");
                if (string.IsNullOrEmpty(manifestJson))
                {
                    throw new InvalidOperationException("Missing MDC_SENSOR_MANIFEST.");
                }

                AppDomain.CurrentDomain.AssemblyResolve += ResolveLoadedAssembly;
                LoadVerifiedAssemblies(fullDir, manifestJson);

                if (verifyOnly)
                {
                    Runner.VerifyLhmType();
                    return 0;
                }

                string profilesJson = Environment.GetEnvironmentVariable("MDC_FAN_PROFILES") ?? "[]";
                if (selfTest)
                {
                    Runner.RunSelfTest(profilesJson);
                    return 0;
                }

                CollectMode initialMode = CollectMode.Full();
                string modeEnv = Environment.GetEnvironmentVariable("MDC_COLLECT_MODE");
                CollectMode parsedMode;
                if (!string.IsNullOrEmpty(modeEnv) && CollectMode.TryParse(modeEnv, out parsedMode))
                {
                    initialMode = parsedMode;
                }

                bool watchMode = !forceOnce && !string.IsNullOrEmpty(libsEnv);
                Runner.RunCollector(watchMode, initialMode, profilesJson);
                return 0;
            }
            catch (Exception ex)
            {
                Exception root = ex.GetBaseException();
                Console.Error.WriteLine(root != null ? root.Message : ex.Message);
                return 1;
            }
        }

        private static bool HasFlag(string[] args, string flag)
        {
            if (args == null) return false;
            for (int i = 0; i < args.Length; i++)
            {
                if (string.Equals(args[i], flag, StringComparison.OrdinalIgnoreCase)) return true;
            }
            return false;
        }

        private static bool TryGetFlagInt(string[] args, string flag, out int value)
        {
            value = 0;
            if (args == null) return false;
            for (int i = 0; i + 1 < args.Length; i++)
            {
                if (string.Equals(args[i], flag, StringComparison.OrdinalIgnoreCase) &&
                    int.TryParse(args[i + 1], NumberStyles.None, CultureInfo.InvariantCulture, out value) &&
                    value > 0)
                {
                    return true;
                }
            }
            return false;
        }

        private static Assembly ResolveLoadedAssembly(object sender, ResolveEventArgs args)
        {
            AssemblyName requested = new AssemblyName(args.Name);
            Assembly found;
            if (!string.IsNullOrEmpty(requested.Name) && LoadedAssemblies.TryGetValue(requested.Name, out found))
            {
                return found;
            }
            return null;
        }

        private static void LoadVerifiedAssemblies(string dir, string manifestJson)
        {
            JavaScriptSerializer serializer = new JavaScriptSerializer();
            IDictionary<string, object> manifest = serializer.DeserializeObject(manifestJson) as IDictionary<string, object>;
            IList libs = manifest != null && manifest.ContainsKey("libraries") ? manifest["libraries"] as IList : null;
            if (libs == null || libs.Count == 0)
            {
                throw new InvalidOperationException("Invalid MDC_SENSOR_MANIFEST libraries list.");
            }

            using (SHA256 sha = SHA256.Create())
            {
                for (int i = 0; i < libs.Count; i++)
                {
                    IDictionary<string, object> entry = libs[i] as IDictionary<string, object>;
                    if (entry == null) continue;
                    string name = entry["name"] as string;
                    string expected = entry["sha256"] as string;
                    if (string.IsNullOrEmpty(name) || string.IsNullOrEmpty(expected))
                    {
                        throw new InvalidOperationException("Invalid manifest library entry.");
                    }
                    byte[] data = File.ReadAllBytes(Path.Combine(dir, name));
                    string actual = BitConverter.ToString(sha.ComputeHash(data)).Replace("-", string.Empty);
                    if (!string.Equals(actual, expected, StringComparison.OrdinalIgnoreCase))
                    {
                        throw new InvalidOperationException("LibreHardwareMonitor SHA-256 mismatch: " + name);
                    }
                    Assembly asm = Assembly.Load(data);
                    string simpleName = asm.GetName().Name;
                    if (!string.IsNullOrEmpty(simpleName))
                    {
                        LoadedAssemblies[simpleName] = asm;
                    }
                }
            }
        }
    }
}
