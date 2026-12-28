using System;
using UnityEngine;

namespace BrainFlowBiosignals
{
    /// <summary>
    /// One EMG channel as game input: a 0-1 level, on/off state with events, and
    /// calibration. The filtering and envelope run in the native core; this
    /// component picks a channel and handles timing.
    /// </summary>
    public class SignalProcessor : MonoBehaviour
    {
        [Header("Threshold")]
        [Tooltip("Level (0-1) that counts as 'active'")]
        [SerializeField] [Range(0f, 1f)] private float activationThreshold = 0.3f;

        [Tooltip("Level it has to drop below to stop being active. A gap stops flicker near the threshold")]
        [SerializeField] [Range(0f, 1f)] private float releaseThreshold = 0.2f;

        [Header("Calibration")]
        [Tooltip("Calibrate as soon as streaming starts")]
        [SerializeField] private bool autoCalibrate = false;
        [Tooltip("Seconds to record: relax for the first part, then flex as hard as you can")]
        [SerializeField] private float calibrationDuration = 3f;

        /// <summary>Muscle effort between rest (0) and calibrated maximum (1).</summary>
        public float NormalizedValue { get; private set; }

        /// <summary>Same as NormalizedValue: the envelope is already smoothed over its window.</summary>
        public float SmoothedValue => NormalizedValue;

        /// <summary>Raw envelope (RMS amplitude, microvolts for OpenBCI).</summary>
        public float Envelope { get; private set; }

        public bool IsActive { get; private set; }
        public bool IsCalibrating { get; private set; }
        public float ActivationStrength => Mathf.Clamp01((NormalizedValue - activationThreshold) / Mathf.Max(1e-4f, 1f - activationThreshold));

        public event Action OnActivated;
        public event Action OnDeactivated;
        /// <summary>Fired when calibration ends; true if a usable range was found.</summary>
        public event Action<bool> OnCalibrationFinished;

        private BrainFlowManager manager;
        private int channel;
        private float calibrationEnd;
        private bool pendingAutoCalibrate;
        private bool thresholdsSent;

        /// <summary>Read from <paramref name="source"/>'s EMG channel <paramref name="channelIndex"/>.</summary>
        public void Bind(BrainFlowManager source, int channelIndex)
        {
            if (manager != null) manager.OnEMGFrame -= HandleFrame;
            manager = source;
            channel = Mathf.Max(0, channelIndex);
            thresholdsSent = false;
            pendingAutoCalibrate = autoCalibrate;
            if (manager != null) manager.OnEMGFrame += HandleFrame;
        }

        private void OnDestroy()
        {
            if (manager != null) manager.OnEMGFrame -= HandleFrame;
        }

        private void HandleFrame(Native.EmgFrame frame)
        {
            var session = manager.Session;
            if (session == null || frame.Normalized.Length == 0) return;
            int ch = Mathf.Min(channel, frame.Normalized.Length - 1);

            if (!thresholdsSent)
            {
                session.SetThresholds(activationThreshold, Mathf.Min(releaseThreshold, activationThreshold));
                thresholdsSent = true;
            }
            if (pendingAutoCalibrate)
            {
                pendingAutoCalibrate = false;
                StartCalibration();
            }
            if (IsCalibrating && Time.unscaledTime >= calibrationEnd)
            {
                FinishCalibration();
            }

            NormalizedValue = frame.Normalized[ch];
            Envelope = frame.Envelope[ch];
            bool active = frame.Active[ch];
            if (active && !IsActive) OnActivated?.Invoke();
            else if (!active && IsActive) OnDeactivated?.Invoke();
            IsActive = active;
        }

        /// <summary>Start calibration: relax, then flex hard, within calibrationDuration.</summary>
        public void StartCalibration()
        {
            var session = manager != null ? manager.Session : null;
            if (session == null)
            {
                Debug.LogWarning("[SignalProcessor] Can't calibrate: not streaming.");
                return;
            }
            session.StartCalibration();
            IsCalibrating = true;
            calibrationEnd = Time.unscaledTime + calibrationDuration;
            Debug.Log("[SignalProcessor] Calibration started. Relax, then flex as hard as you can...");
        }

        private void FinishCalibration()
        {
            IsCalibrating = false;
            var session = manager.Session;
            if (session == null) return;
            session.FinishCalibration();
            // the native thread applies it on its next pass, within about 10 ms
            StartCoroutine(ReportCalibration(session));
        }

        private System.Collections.IEnumerator ReportCalibration(Native.BiosignalSession session)
        {
            yield return new WaitForSecondsRealtime(0.05f);
            if (manager == null || manager.Session != session) yield break;
            bool ok = session.TryGetRange(channel, out double rest, out double max);
            if (ok) Debug.Log($"[SignalProcessor] Calibration complete. Rest {rest:F1}, max {max:F1}");
            else Debug.LogWarning("[SignalProcessor] Calibration found no difference between rest and flex; keeping the old range.");
            OnCalibrationFinished?.Invoke(ok);
        }

        /// <summary>Set the rest and maximum envelope by hand (same units as Envelope).</summary>
        public void SetRange(float rest, float max)
        {
            var session = manager != null ? manager.Session : null;
            if (session != null) session.SetRange(channel, rest, max);
        }

        /// <summary>Set the activation threshold (0-1). The release threshold keeps its gap below it.</summary>
        public void SetThreshold(float threshold)
        {
            float gap = activationThreshold - releaseThreshold;
            activationThreshold = Mathf.Clamp01(threshold);
            releaseThreshold = Mathf.Clamp(activationThreshold - gap, 0f, activationThreshold);
            thresholdsSent = false;
        }

        /// <summary>Clear the current values (until the next frame arrives).</summary>
        public void Reset()
        {
            NormalizedValue = 0f;
            Envelope = 0f;
            IsActive = false;
        }
    }
}
