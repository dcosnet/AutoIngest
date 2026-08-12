using System.Drawing;

namespace AutoIngest.App
{
    /// <summary>
    /// Shared dark-theme palette. Extracted from MainForm so the settings dialog and any future
    /// UI reuse the exact same colors. Hex values match the existing MainForm constants.
    /// </summary>
    public static class Theme
    {
        public static readonly Color BG       = Color.FromArgb(30, 30, 30);
        public static readonly Color BG2      = Color.FromArgb(42, 42, 42);
        public static readonly Color BG_DARK  = Color.FromArgb(20, 20, 20);
        public static readonly Color TEXT     = Color.FromArgb(224, 224, 224);
        public static readonly Color TEXT_DIM = Color.FromArgb(153, 153, 153);
        public static readonly Color ACCENT   = Color.FromArgb(88, 166, 255);
        public static readonly Color GREEN    = Color.FromArgb(63, 185, 80);
        public static readonly Color RED      = Color.FromArgb(248, 81, 73);
        public static readonly Color BORDER   = Color.FromArgb(68, 68, 68);
    }
}
