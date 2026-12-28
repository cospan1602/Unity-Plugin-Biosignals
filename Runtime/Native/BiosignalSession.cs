using System;
using System.Runtime.InteropServices;

namespace BrainFlowBiosignals.Native
{
    /// <summary>Thrown when BrainFlow or the native core reports an error.</summary>
    public class BiosignalException : Exception
    {
        public BiosignalException(string message) : base(message) { }
    }

    /// <summary>How to reach the board. Leave fields empty that your board doesn't use.</summary>
    public struct ConnectionParams
    {
        public string SerialPort;
        public string MacAddress;
        public string IpAddress;
        public int IpPort;
        public int Timeout;
        public string OtherInfo;
    }

    /// <summary>EMG processing settings. The sample rate always comes from the board.</summary>
    public struct EmgSettings
    {
        /// <summary>High-pass corner (Hz): removes offset, drift and movement.</summary>
        public double HighpassHz;
        /// <summary>Low-pass corner (Hz). Capped at 45% of the board's sample rate.</summary>
        public double LowpassHz;
        /// <summary>Mains frequency to notch out: 50, 60, or 0 for none.</summary>
        public double MainsHz;
        /// <summary>RMS envelope window in seconds.</summary>
        public double WindowSeconds;
        /// <summary>Normalised level (0-1) that switches a channel on.</summary>
        public double OnThreshold;
        /// <summary>Normalised level that switches it off again.</summary>
        public double OffThreshold;

        public static EmgSettings Default => new EmgSettings
        {
            HighpassHz = 20,
            LowpassHz = 450,
            MainsHz = 60,
            WindowSeconds = 0.1,
            OnThreshold = 0.3,
            OffThreshold = 0.2,
        };
    }

    /// <summary>Latest processed values for every EMG channel.</summary>
    public sealed class EmgFrame
    {
        public float[] Envelope;
        public float[] Normalized;
        public bool[] Active;
        public long Samples;
        public bool Calibrating;

        internal EmgFrame(int channels)
        {
            Envelope = new float[channels];
            Normalized = new float[channels];
            Active = new bool[channels];
        }
    }

    /// <summary>BrainFlow's BoardController library, loaded from a path.</summary>
    public sealed class BrainFlowLibrary : IDisposable
    {
        internal readonly BrainFlowLibraryHandle Handle;

        public BrainFlowLibrary(string path)
        {
            Handle = NativeMethods.bsig_brainflow_load(NativeMethods.Utf8(path));
            if (Handle.IsInvalid) throw new BiosignalException(NativeMethods.LastError());
        }

        /// <summary>Version of the native core.</summary>
        public static string CoreVersion => Marshal.PtrToStringAnsi(NativeMethods.bsig_version());

        public void GetBoardInfo(int boardId, out int sampleRate, out int emgChannels)
        {
            if (NativeMethods.bsig_board_info(Handle, boardId, out sampleRate, out emgChannels) != 0)
                throw new BiosignalException(NativeMethods.LastError());
        }

        public void Dispose() => Handle.Dispose();
    }

    /// <summary>
    /// A connected, streaming board. Samples are read and processed on a native
    /// background thread; call <see cref="Read"/> each frame for the latest values.
    /// </summary>
    public sealed class BiosignalSession : IDisposable
    {
        private readonly SessionHandle handle;
        private readonly byte[] activeBuf;

        public int Channels { get; }
        public double SampleRate { get; }

        public BiosignalSession(BrainFlowLibrary library, int boardId, ConnectionParams connection, EmgSettings settings)
        {
            var strings = new IntPtr[4];
            try
            {
                strings[0] = Alloc(connection.SerialPort);
                strings[1] = Alloc(connection.MacAddress);
                strings[2] = Alloc(connection.IpAddress);
                strings[3] = Alloc(connection.OtherInfo);
                var p = new NativeMethods.Params
                {
                    SerialPort = strings[0],
                    MacAddress = strings[1],
                    IpAddress = strings[2],
                    OtherInfo = strings[3],
                    IpPort = connection.IpPort,
                    Timeout = connection.Timeout,
                };
                var c = new NativeMethods.EmgConfig
                {
                    HighpassHz = settings.HighpassHz,
                    LowpassHz = settings.LowpassHz,
                    MainsHz = settings.MainsHz,
                    WindowSeconds = settings.WindowSeconds,
                    OnThreshold = settings.OnThreshold,
                    OffThreshold = settings.OffThreshold,
                };
                handle = NativeMethods.bsig_session_start(library.Handle, boardId, ref p, ref c);
            }
            finally
            {
                foreach (var s in strings)
                    if (s != IntPtr.Zero) Marshal.FreeHGlobal(s);
            }
            if (handle.IsInvalid) throw new BiosignalException(NativeMethods.LastError());
            Channels = NativeMethods.bsig_session_channels(handle);
            SampleRate = NativeMethods.bsig_session_sample_rate(handle);
            activeBuf = new byte[Channels];
        }

        public EmgFrame CreateFrame() => new EmgFrame(Channels);

        /// <summary>Fills <paramref name="frame"/> with the latest values. Allocates nothing.</summary>
        public void Read(EmgFrame frame)
        {
            int code = NativeMethods.bsig_session_read(handle, frame.Envelope, frame.Normalized, activeBuf,
                Math.Min(Channels, frame.Envelope.Length), out frame.Samples, out byte calibrating);
            for (int i = 0; i < activeBuf.Length && i < frame.Active.Length; i++) frame.Active[i] = activeBuf[i] != 0;
            frame.Calibrating = calibrating != 0;
            if (code != 0) throw new BiosignalException(NativeMethods.LastError());
        }

        /// <summary>Start recording calibration data: relax, then flex as hard as you can.</summary>
        public void StartCalibration() => Check(NativeMethods.bsig_session_start_calibration(handle));

        /// <summary>Finish calibration. Check <see cref="TryGetRange"/> to see which channels succeeded.</summary>
        public void FinishCalibration() => Check(NativeMethods.bsig_session_finish_calibration(handle));

        /// <summary>The channel's rest and maximum envelope, if calibrated or set.</summary>
        public bool TryGetRange(int channel, out double rest, out double max)
        {
            int r = NativeMethods.bsig_session_get_range(handle, channel, out rest, out max);
            if (r < 0) throw new BiosignalException(NativeMethods.LastError());
            return r == 1;
        }

        public void SetRange(int channel, double rest, double max) =>
            Check(NativeMethods.bsig_session_set_range(handle, channel, rest, max));

        public void SetThresholds(double on, double off) =>
            Check(NativeMethods.bsig_session_set_thresholds(handle, on, off));

        public void Dispose() => handle.Dispose();

        private static void Check(int code)
        {
            if (code != 0) throw new BiosignalException(NativeMethods.LastError());
        }

        private static IntPtr Alloc(string s)
        {
            var bytes = NativeMethods.Utf8(s);
            var p = Marshal.AllocHGlobal(bytes.Length);
            Marshal.Copy(bytes, 0, p, bytes.Length);
            return p;
        }
    }
}
