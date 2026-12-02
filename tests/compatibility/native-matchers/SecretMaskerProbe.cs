using System.Reflection;
using System.Text;
using GitHub.DistributedTask.Pipelines;
using GitHub.Runner.Common;
using GitHub.Runner.Worker;
using Newtonsoft.Json.Linq;

public static class SecretMaskerProbe
{
    public static object Categories(JObject input)
    {
        return input["names"]!.Values<string>().ToDictionary(name => name!, name => {
            var regex = new System.Text.RegularExpressions.Regex(@"\A\p{" + name + @"}\z", System.Text.RegularExpressions.RegexOptions.CultureInvariant);
            var ranges = new List<int[]>();
            int? start = null;
            for (var unit = 0; unit <= 65536; unit++)
            {
                var matched = unit < 65536 && regex.IsMatch(((char)unit).ToString());
                if (matched) start ??= unit;
                else if (start != null) { ranges.Add(new[] { start.Value, unit }); start = null; }
            }
            return ranges;
        });
    }

    public static object Run(JObject input)
    {
        var directory = Path.Combine(Path.GetTempPath(), "chimera-mask-probe-" + Guid.NewGuid());
        Directory.CreateDirectory(directory);
        var previousCulture = System.Globalization.CultureInfo.CurrentCulture;
        System.Globalization.CultureInfo.CurrentCulture = new((string?)input["culture"] ?? "");
        try
        {
            using var host = new HostContext("Worker", Path.Combine(directory, "probe.log"));
            var flags = BindingFlags.Instance | BindingFlags.NonPublic;
            var encoders = (System.Collections.IEnumerable)host.SecretMasker.GetType()
                .GetField("m_valueEncoders", flags)!.GetValue(host.SecretMasker)!;
            var values = input["values"]?.Values<string>().Select(value => value!).ToArray() ?? Array.Empty<string>();
            var encoded = values.Select(value => encoders.Cast<Delegate>().ToDictionary(
                encoder => encoder.Method.Name,
                encoder => ((string)encoder.DynamicInvoke(value)!).Select(unit => (int)unit).ToArray()
            )).ToArray();
            foreach (var value in values) host.SecretMasker.AddValue(value);
            foreach (var pattern in input["regexes"]?.Values<string>() ?? Enumerable.Empty<string>())
                host.SecretMasker.AddRegex(pattern);
            if (input["job"] is JObject job)
            {
                var worker = new Worker();
                worker.Initialize(host);
                try
                {
                    typeof(Worker).GetMethod("InitializeSecretMasker", flags)!
                        .Invoke(worker, new object[] { job.ToObject<AgentJobRequestMessage>()! });
                }
                catch (TargetInvocationException error) when (error.InnerException != null)
                {
                    System.Runtime.ExceptionServices.ExceptionDispatchInfo.Capture(error.InnerException).Throw();
                    throw;
                }
            }
            var context = DispatchProxy.Create<IExecutionContext, MaskContextProxy>();
            var proxy = (MaskContextProxy)(object)context;
            proxy.Context = context;
            proxy.DirectoryPath = directory;
            var command = new AddMaskCommandExtension();
            command.Initialize(host);
            foreach (var value in input["dynamic"]?.Values<string>() ?? Enumerable.Empty<string>())
            {
                var line = "::add-mask::" + value!.Replace("%", "%25").Replace("\r", "%0D").Replace("\n", "%0A");
                if (!ActionCommand.TryParseV2(line, new HashSet<string> { "add-mask" }, out var parsed))
                    throw new InvalidOperationException("Unable to parse fixture add-mask command");
                command.ProcessCommand(context, line, parsed, null!);
            }
            var masked = (input["texts"]?.Values<string>() ?? Enumerable.Empty<string>()).Select(text =>
            {
                var result = host.SecretMasker.MaskSecrets(text);
                // Publication encodes .NET UTF-16 strings as UTF-8, replacing lone surrogates.
                return Encoding.UTF8.GetString(Encoding.UTF8.GetBytes(result));
            }).ToArray();
            return new { encoded, masked, issues = proxy.Issues };
        }
        finally
        {
            System.Globalization.CultureInfo.CurrentCulture = previousCulture;
            Directory.Delete(directory, true);
        }
    }
}

public class MaskContextProxy : SummaryContextProxy
{
    protected override object? Invoke(MethodInfo? method, object?[]? args)
    {
        if (method!.Name == "get_EchoOnActionCommand") return false;
        return base.Invoke(method, args);
    }
}
