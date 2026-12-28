using System;
using System.Runtime.InteropServices;

namespace BrainFlowBiosignals.Native
{
    /// <summary>
    /// P/Invoke declarations for the Rust core (Native~/biosignals-core/src/ffi.rs).
    /// Keep in sync with that file.
    /// </summary>
    internal static class NativeMethods
    {
#if UNITY_IOS && !UNITY_EDITOR
        internal const string Lib = "__Internal";
#else
        internal const string Lib = "biosignals_core";
#endif

        [StructLayout(LayoutKind.Sequential)]
        internal struct Params
        {
            public IntPtr SerialPort;
            public IntPtr MacAddress;
            public IntPtr IpAddress;
            public IntPtr OtherInfo;
            public int IpPort;
            public int Timeout;
        }

        [StructLayout(LayoutKind.Sequential)]
        internal struct EmgConfig
        {
            public double HighpassHz;
            public double LowpassHz;
            public double MainsHz;
            public double WindowSeconds;
            public double OnThreshold;
            public double OffThreshold;
        }

        [DllImport(Lib)] internal static extern IntPtr bsig_version();
        [DllImport(Lib)] internal static extern int bsig_last_error(byte[] buf, int len);

        [DllImport(Lib)] internal static extern BrainFlowLibraryHandle bsig_brainflow_load(byte[] pathUtf8);
        [DllImport(Lib)] internal static extern void bsig_brainflow_free(IntPtr bf);
        [DllImport(Lib)] internal static extern int bsig_board_info(BrainFlowLibraryHandle bf, int boardId, out int sampleRate, out int emgChannels);

        [DllImport(Lib)] internal static extern SessionHandle bsig_session_start(BrainFlowLibraryHandle bf, int boardId, ref Params p, ref EmgConfig config);
        [DllImport(Lib)] internal static extern void bsig_session_stop(IntPtr s);
        [DllImport(Lib)] internal static extern int bsig_session_channels(SessionHandle s);
        [DllImport(Lib)] internal static extern double bsig_session_sample_rate(SessionHandle s);
        [DllImport(Lib)]
        internal static extern int bsig_session_read(SessionHandle s, float[] envelope, float[] normalized, byte[] active,
            int len, out long samples, out byte calibrating);
        [DllImport(Lib)] internal static extern int bsig_session_start_calibration(SessionHandle s);
        [DllImport(Lib)] internal static extern int bsig_session_finish_calibration(SessionHandle s);
        [DllImport(Lib)] internal static extern int bsig_session_get_range(SessionHandle s, int channel, out double rest, out double max);
        [DllImport(Lib)] internal static extern int bsig_session_set_range(SessionHandle s, int channel, double rest, double max);
        [DllImport(Lib)] internal static extern int bsig_session_set_thresholds(SessionHandle s, double on, double off);

        internal static string LastError()
        {
            var buf = new byte[512];
            int n = bsig_last_error(buf, buf.Length);
            if (n >= buf.Length)
            {
                buf = new byte[n + 1];
                n = bsig_last_error(buf, buf.Length);
            }
            return System.Text.Encoding.UTF8.GetString(buf, 0, Math.Min(n, buf.Length - 1));
        }

        internal static byte[] Utf8(string s)
        {
            var bytes = System.Text.Encoding.UTF8.GetBytes(s ?? "");
            var z = new byte[bytes.Length + 1];
            Buffer.BlockCopy(bytes, 0, z, 0, bytes.Length);
            return z;
        }
    }

    internal sealed class BrainFlowLibraryHandle : SafeHandle
    {
        public BrainFlowLibraryHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle()
        {
            NativeMethods.bsig_brainflow_free(handle);
            return true;
        }
    }

    internal sealed class SessionHandle : SafeHandle
    {
        public SessionHandle() : base(IntPtr.Zero, true) { }
        public override bool IsInvalid => handle == IntPtr.Zero;
        protected override bool ReleaseHandle()
        {
            NativeMethods.bsig_session_stop(handle);
            return true;
        }
    }
}
