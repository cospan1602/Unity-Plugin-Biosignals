// Usage: dotnet run -- <path to libBoardController> 
// The directory holding libbiosignals_core must be on the library search path
// (LD_LIBRARY_PATH / DYLD_LIBRARY_PATH / PATH).
using System;
using System.Threading;
using BrainFlowBiosignals.Native;

static class Program
{
    const int SyntheticBoard = -1;
    static int failures;

    static void Check(bool ok, string what)
    {
        Console.WriteLine((ok ? "ok   " : "FAIL ") + what);
        if (!ok) failures++;
    }

    static int Main(string[] args)
    {
        if (args.Length != 1)
        {
            Console.Error.WriteLine("usage: NativeSmoke <path to libBoardController>");
            return 2;
        }

        Console.WriteLine("core " + BrainFlowLibrary.CoreVersion);

        try
        {
            new BrainFlowLibrary("/does/not/exist/libBoardController");
            Check(false, "loading a missing library throws");
        }
        catch (BiosignalException e)
        {
            Check(e.Message.Contains("couldn't load BrainFlow"), "loading a missing library throws: " + e.Message);
        }

        using (var bf = new BrainFlowLibrary(args[0]))
        {
            bf.GetBoardInfo(SyntheticBoard, out int rate, out int channels);
            Check(rate > 0 && channels > 0, $"board info: {rate} Hz, {channels} EMG channels");

            var settings = EmgSettings.Default;
            settings.MainsHz = 50;
            using (var session = new BiosignalSession(bf, SyntheticBoard, new ConnectionParams(), settings))
            {
                Check(session.Channels == channels, "session channel count");
                Check(session.SampleRate == rate, "session sample rate");

                Thread.Sleep(1000);
                var frame = session.CreateFrame();
                session.Read(frame);
                double expected = rate * 1.0;
                Check(frame.Samples > expected * 0.7 && frame.Samples < expected * 1.3, $"{frame.Samples} samples after 1 s");
                bool finite = true;
                foreach (var e in frame.Envelope) finite &= e > 0 && !float.IsNaN(e) && !float.IsInfinity(e);
                Check(finite, "envelopes are positive and finite: " + string.Join(", ", frame.Envelope));
                bool inRange = true;
                foreach (var n in frame.Normalized) inRange &= n >= 0 && n <= 1;
                Check(inRange, "normalized values in 0..1");

                Check(!session.TryGetRange(0, out _, out _), "no range before calibration");
                session.StartCalibration();
                Thread.Sleep(1500);
                session.Read(frame);
                Check(frame.Calibrating, "calibrating flag set");
                session.FinishCalibration();
                Thread.Sleep(100);
                session.Read(frame);
                Check(!frame.Calibrating, "calibrating flag cleared");
                bool calibrated = session.TryGetRange(0, out double rest, out double max);
                Check(calibrated && max > rest, $"calibrated range {rest:F2} .. {max:F2}");

                session.SetRange(0, 0, 1e9);
                session.SetThresholds(0.5, 0.4);
                Thread.Sleep(100);
                session.Read(frame);
                Check(!frame.Active[0], "huge range means channel 0 reads as off");

                try
                {
                    session.SetRange(0, 5, 1);
                    Check(false, "bad range throws");
                }
                catch (BiosignalException e)
                {
                    Check(e.Message.Contains("max must be greater"), "bad range throws: " + e.Message);
                }

                try
                {
                    new BiosignalSession(bf, SyntheticBoard, new ConnectionParams(), settings);
                    Check(false, "second session on the same board throws");
                }
                catch (BiosignalException e)
                {
                    Check(e.Message.Contains("another board is created"), "second session throws: " + e.Message);
                }
            }

            // stopped sessions release the board, so it can be opened again
            using (var again = new BiosignalSession(bf, SyntheticBoard, new ConnectionParams(), EmgSettings.Default))
            {
                Thread.Sleep(200);
                var frame = again.CreateFrame();
                again.Read(frame);
                Check(frame.Samples > 0, "board reopens after dispose");
            }
        }

        Console.WriteLine(failures == 0 ? "all passed" : $"{failures} failed");
        return failures == 0 ? 0 : 1;
    }
}
