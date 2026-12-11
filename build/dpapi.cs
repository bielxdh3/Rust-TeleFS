using System;
using System.Security.Cryptography;

internal static class TeleDiscoDpapi
{
    private static int Main(string[] args)
    {
        try
        {
            if (args.Length != 1 || (args[0] != "protect" && args[0] != "unprotect"))
                throw new ArgumentException("Use protect ou unprotect.");

            byte[] input = Convert.FromBase64String(Console.In.ReadToEnd());
            byte[] output = args[0] == "protect"
                ? ProtectedData.Protect(input, null, DataProtectionScope.CurrentUser)
                : ProtectedData.Unprotect(input, null, DataProtectionScope.CurrentUser);
            Console.Out.Write(Convert.ToBase64String(output));
            return 0;
        }
        catch (Exception e)
        {
            Console.Error.Write(e.Message);
            return 1;
        }
    }
}
