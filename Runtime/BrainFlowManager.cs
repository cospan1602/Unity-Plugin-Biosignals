using System;
using BrainFlowBiosignals.Native;
using UnityEngine;

namespace BrainFlowBiosignals
{
    public enum MainsFrequency
    {
        None = 0,
        Hz50 = 50,
        Hz60 = 60,
    }

    /// <summary>
    /// Connects to a BrainFlow board and streams EMG through the native core.
    /// Reading and filtering happen on a background thread, on every sample;
    /// this component copies the latest values once per frame.
    /// </summary>
    public class BrainFlowManager : MonoBehaviour
    {
        [Header("Board Configuration")]
        [Tooltip("BrainFlow board ID. -1 = Synthetic (testing), 0 = Cyton, 1 = Ganglion, 2 = Cyton + Daisy")]
        [SerializeField] private int boardId = -1;

        [Tooltip("Serial port for the board (e.g., COM3 on Windows, /dev/ttyUSB0 on Linux)")]
        [SerializeField] private string serialPort = "";

        [Tooltip("MAC address, for Bluetooth boards that need it")]
        [SerializeField] private string macAddress = "";

        [Tooltip("IP address and port, for WiFi boards")]
        [SerializeField] private string ipAddress = "";
        [SerializeField] private int ipPort = 0;

        [Tooltip("Connection timeout in seconds (0 = BrainFlow default)")]
        [SerializeField] private int timeout = 0;

        [Header("EMG Processing")]
        [Tooltip("Mains hum to remove: 60 Hz in the Americas, 50 Hz in most other places")]
        [SerializeField] private MainsFrequency mainsFrequency = MainsFrequency.Hz60;

        [Tooltip("High-pass corner (Hz). Removes the board's DC offset, drift and movement")]
        [SerializeField] private float highpassHz = 20f;

        [Tooltip("Low-pass corner (Hz). Capped at 45% of the board's sample rate")]
        [SerializeField] private float lowpassHz = 450f;

        [Tooltip("Envelope window in seconds. Longer is steadier, shorter reacts faster")]
        [SerializeField] [Range(0.02f, 1f)] private float envelopeWindow = 0.1f;

        [Header("Advanced")]
        [Tooltip("Full path to BrainFlow's BoardController library. Leave empty to find it automatically")]
        [SerializeField] private string brainFlowLibraryPath = "";

        [Header("Debug")]
        [SerializeField] private bool logDataToConsole = false;

        /// <summary>
        /// Fired every frame while streaming, with each channel's envelope (muscle
        /// effort as RMS amplitude, in microvolts for OpenBCI boards).
        /// </summary>
        public event Action<float[]> OnEMGDataReceived;

        /// <summary>Fired every frame while streaming, with all processed values.</summary>
        public event Action<EmgFrame> OnEMGFrame;

        public bool IsStreaming => session != null;
        public bool IsInitialized => library != null;
        public int SamplingRate { get; private set; }

        /// <summary>Number of EMG channels on the board.</summary>
        public int EMGChannelCount { get; private set; }

        /// <summary>Latest values, or null when not streaming.</summary>
        public EmgFrame LatestFrame { get; private set; }

        /// <summary>The native session, for calibration and thresholds. Null when not streaming.</summary>
        public BiosignalSession Session => session;

        private BrainFlowLibrary library;
        private BiosignalSession session;

        private void Start()
        {
            InitializeBoard();
        }

        private void Update()
        {
            if (session == null) return;
            try
            {
                session.Read(LatestFrame);
            }
            catch (BiosignalException e)
            {
                Debug.LogError($"[BrainFlowManager] Stream stopped: {e.Message}");
                StopStreaming();
                return;
            }

            OnEMGDataReceived?.Invoke(LatestFrame.Envelope);
            OnEMGFrame?.Invoke(LatestFrame);

            if (logDataToConsole)
            {
                Debug.Log($"[BrainFlowManager] EMG envelope: {string.Join(", ", LatestFrame.Envelope)}");
            }
        }

        private void OnDestroy()
        {
            StopStreaming();
            ReleaseBoard();
        }

        /// <summary>
        /// Load BrainFlow and read the board's sample rate and channels. Called
        /// automatically by Start and StartStreaming.
        /// </summary>
        public void InitializeBoard()
        {
            if (library != null) return;

            string path = BrainFlowPaths.ResolveBoardController(brainFlowLibraryPath);
            try
            {
                library = new BrainFlowLibrary(path);
                library.GetBoardInfo(boardId, out int rate, out int channels);
                SamplingRate = rate;
                EMGChannelCount = channels;
                Debug.Log($"[BrainFlowManager] Board {boardId}: {rate} Hz, {channels} EMG channels (core {BrainFlowLibrary.CoreVersion})");
            }
            catch (BiosignalException e)
            {
                Debug.LogError($"[BrainFlowManager] Failed to initialize board: {e.Message}");
                library?.Dispose();
                library = null;
            }
            catch (DllNotFoundException e)
            {
                Debug.LogError($"[BrainFlowManager] Native core not found for this platform: {e.Message}");
            }
        }

        /// <summary>Connect to the board and start streaming.</summary>
        public void StartStreaming()
        {
            if (session != null) return;
            InitializeBoard();
            if (library == null) return;

            try
            {
                session = new BiosignalSession(library, boardId, Connection, Settings);
                LatestFrame = session.CreateFrame();
                Debug.Log("[BrainFlowManager] Streaming started.");
            }
            catch (BiosignalException e)
            {
                Debug.LogError($"[BrainFlowManager] Failed to start streaming: {e.Message}");
            }
        }

        /// <summary>Stop streaming and disconnect from the board.</summary>
        public void StopStreaming()
        {
            if (session == null) return;
            session.Dispose();
            session = null;
            LatestFrame = null;
            Debug.Log("[BrainFlowManager] Streaming stopped.");
        }

        /// <summary>Unload BrainFlow. Streaming stops first.</summary>
        public void ReleaseBoard()
        {
            StopStreaming();
            library?.Dispose();
            library = null;
        }

        /// <summary>Latest normalized EMG (0-1) for a channel.</summary>
        public float GetNormalizedEMG(int channelIndex)
        {
            if (LatestFrame == null || LatestFrame.Normalized.Length == 0) return 0f;
            return LatestFrame.Normalized[Mathf.Clamp(channelIndex, 0, LatestFrame.Normalized.Length - 1)];
        }

        private ConnectionParams Connection => new ConnectionParams
        {
            SerialPort = serialPort,
            MacAddress = macAddress,
            IpAddress = ipAddress,
            IpPort = ipPort,
            Timeout = timeout,
        };

        private EmgSettings Settings
        {
            get
            {
                var s = EmgSettings.Default;
                s.MainsHz = (int)mainsFrequency;
                s.HighpassHz = highpassHz;
                s.LowpassHz = lowpassHz;
                s.WindowSeconds = envelopeWindow;
                return s;
            }
        }
    }
}
