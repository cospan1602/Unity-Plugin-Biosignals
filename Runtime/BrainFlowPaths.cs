using System.Collections.Generic;
using System.IO;
using UnityEngine;

namespace BrainFlowBiosignals
{
    /// <summary>
    /// Finds BrainFlow's BoardController library for the current platform.
    /// </summary>
    public static class BrainFlowPaths
    {
        public const string PackageName = "com.biosignals.brainflow-unity";

        /// <summary>BoardController's file name on this platform.</summary>
        public static string BoardControllerFileName
        {
            get
            {
#if UNITY_EDITOR_WIN || (UNITY_STANDALONE_WIN && !UNITY_EDITOR)
                return "BoardController.dll";
#elif UNITY_EDITOR_OSX || (UNITY_STANDALONE_OSX && !UNITY_EDITOR) || UNITY_IOS
                return "libBoardController.dylib";
#else
                return "libBoardController.so";
#endif
            }
        }

        /// <summary>Folders searched for BoardController, most specific first.</summary>
        public static IEnumerable<string> SearchFolders()
        {
#if UNITY_EDITOR
            // inside this package, then the old manual setup in Assets/Plugins
            string package = Path.GetFullPath(Path.Combine("Packages", PackageName));
            yield return Path.Combine(package, "Runtime", "Plugins", EditorPlatformFolder);
            yield return Path.Combine(Application.dataPath, "Plugins", EditorPlatformFolder);
            yield return Path.Combine(Application.dataPath, "Plugins");
#elif UNITY_STANDALONE_OSX
            yield return Path.Combine(Application.dataPath, "PlugIns");
            yield return Path.Combine(Application.dataPath, "Plugins");
#elif UNITY_STANDALONE
            yield return Path.Combine(Application.dataPath, "Plugins", "x86_64");
            yield return Path.Combine(Application.dataPath, "Plugins");
#else
            // Android and others: the OS finds libraries packaged with the app by name
            yield break;
#endif
        }

#if UNITY_EDITOR
        private static string EditorPlatformFolder
        {
            get
            {
#if UNITY_EDITOR_WIN
                return Path.Combine("Windows", "x86_64");
#elif UNITY_EDITOR_OSX
                return "macOS";
#else
                return Path.Combine("Linux", "x86_64");
#endif
            }
        }
#endif

        /// <summary>
        /// Path to BoardController: <paramref name="overridePath"/> if set, else the
        /// first search folder that has it, else the bare file name for the OS to find.
        /// </summary>
        public static string ResolveBoardController(string overridePath = null)
        {
            if (!string.IsNullOrEmpty(overridePath)) return overridePath;
            foreach (string folder in SearchFolders())
            {
                string candidate = Path.Combine(folder, BoardControllerFileName);
                if (File.Exists(candidate)) return candidate;
            }
            return BoardControllerFileName;
        }
    }
}
