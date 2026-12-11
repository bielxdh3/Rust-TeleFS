using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed class TeleDiscoTray : ApplicationContext
{
    private readonly string node, root, data;
    private readonly NotifyIcon icon;
    private bool busy;

    private TeleDiscoTray(string[] args)
    {
        node = Path.GetFullPath(args[0]);
        root = Path.GetFullPath(args[1]);
        data = Path.GetFullPath(args[2]);
        var menu = new ContextMenuStrip();
        menu.Items.Add("Abrir TeleDisco", null, async (s, e) => await Run("--panel"));
        menu.Items.Add("Abrir unidade", null, async (s, e) => await Run("--open-drive"));
        menu.Items.Add("Montar unidade", null, async (s, e) => await Run("--mount"));
        menu.Items.Add("Desmontar", null, async (s, e) => await Run("--unmount"));
        menu.Items.Add(new ToolStripSeparator());
        menu.Items.Add("Sair", null, async (s, e) => await Run("--stop"));
        icon = new NotifyIcon {
            Text = "Xerife TeleDisco", Icon = new Icon(Path.Combine(root, "assets", "icon.ico")),
            ContextMenuStrip = menu, Visible = true
        };
        icon.DoubleClick += async (s, e) => await Run("--panel");
        var initial = new System.Windows.Forms.Timer { Interval = 100 };
        initial.Tick += async (s, e) => {
            initial.Stop(); initial.Dispose();
            if (!await Run("--oculto")) ExitThread();
        };
        initial.Start();
    }

    private static string Quote(string value)
    {
        // Paths have no quotes on Windows; trim trailing separators before quoting.
        return "\"" + value.TrimEnd('\\') + "\"";
    }

    private int Invoke(string command)
    {
        var start = new ProcessStartInfo(node, Quote(Path.Combine(root, "launcher.js")) + " " + command + " --no-tray") {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = root
        };
        start.EnvironmentVariables["TELEDISCO_DATA_DIR"] = data;
        start.EnvironmentVariables["TEMP"] = Path.Combine(data, "tmp");
        start.EnvironmentVariables["TMP"] = Path.Combine(data, "tmp");
        Directory.CreateDirectory(start.EnvironmentVariables["TEMP"]);
        using (var process = Process.Start(start)) {
            process.WaitForExit();
            return process.ExitCode;
        }
    }

    private async Task<bool> Run(string command)
    {
        if (busy) return false;
        busy = true;
        try {
            int result = await Task.Run(() => Invoke(command));
            if (command == "--stop" && result == 2) {
                if (MessageBox.Show("Há transferências em andamento. Encerrar mesmo assim?", "TeleDisco", MessageBoxButtons.YesNo, MessageBoxIcon.Warning) != DialogResult.Yes) return false;
                result = await Task.Run(() => Invoke("--force-stop"));
            }
            if (result != 0) {
                MessageBox.Show("Não foi possível concluir a operação. Abra o painel para verificar o estado.", "TeleDisco");
                return false;
            }
            if (command == "--stop") ExitThread();
            return true;
        } catch (Exception e) {
            MessageBox.Show(e.Message, "TeleDisco");
            return false;
        } finally { busy = false; }
    }

    protected override void ExitThreadCore()
    {
        icon.Visible = false;
        icon.Dispose();
        base.ExitThreadCore();
    }

    [STAThread]
    public static void Main(string[] args)
    {
        if (args.Length != 3) return;
        bool first;
        string id;
        using (var sha = SHA256.Create()) {
            id = BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(Path.GetFullPath(args[2]).ToLowerInvariant()))).Replace("-", "");
        }
        using (var mutex = new Mutex(true, @"Local\TeleDiscoTray-" + id, out first)) {
            if (!first) return;
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new TeleDiscoTray(args));
        }
    }
}
