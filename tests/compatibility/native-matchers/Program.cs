using System.Text.RegularExpressions;
using System.Runtime.InteropServices;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using GitHub.Runner.Worker;
using GitHub.Runner.Common;

string? line;
while ((line=Console.ReadLine())!=null) {
    try {
        var input=JObject.Parse(line);
        object? result=null;
        switch ((string?)input["op"]) {
            case "secretMask": result=SecretMaskerProbe.Run(input);break;
            case "regexCategories": result=SecretMaskerProbe.Categories(input);break;
            case "fileCommands": result=FileCommandProbe.Run(input);break;
            case "outputName": {
                new GitHub.Runner.Worker.ExecutionContext().SetOutput((string?)input["name"]!,"value",out var reference);
                result=reference;break;
            }
            case "envFile": result=EnvFileProbe.Run(input);break;
            case "summaryFile": result=SummaryProbe.Run(input);break;
            case "version": result=new { runtime=RuntimeInformation.FrameworkDescription, worker=typeof(IssueMatcher).Assembly.FullName, probeVersion=3, operations=new[]{"regex","matcher","command","timespan","casefold","blocks","configText","configFile","outputColor","summaryFile","envFile","outputName","fileCommands","secretMask","regexCategories"} };break;
            case "outputColor": {
                var type=typeof(GitHub.Runner.Worker.Handlers.OutputManager);
                var flags=System.Reflection.BindingFlags.NonPublic|System.Reflection.BindingFlags.Static;
                var regex=(Regex)type.GetField("_colorCodeRegex",flags)!.GetValue(null)!;
                var prefix=(string)type.GetField("_colorCodePrefix",flags)!.GetRawConstantValue()!;
                var text=(string)input["line"]!;
                result=text.Contains(prefix)?regex.Replace(text,string.Empty):text;
                break;
            }
            case "casefold": {
                var candidates=Enumerable.Range(0,65536).Where(value=>!char.IsSurrogate((char)value)).GroupBy(value=>char.ToLowerInvariant((char)value)).Where(group=>group.Count()>1);
                var groups=new List<int[]>();
                foreach(var candidate in candidates) {
                    var remaining=candidate.ToList();
                    while(remaining.Count>0) {
                        var regex=new Regex("(?i)^\\u"+remaining[0].ToString("X4")+"$",RegexOptions.CultureInvariant|RegexOptions.ECMAScript);
                        var group=remaining.Where(value=>regex.IsMatch(((char)value).ToString())).ToArray();
                        if(group.Length>1) groups.Add(group);
                        remaining.RemoveAll(value=>group.Contains(value));
                    }
                }
                result=groups;break;
            }
            case "blocks": {
                var type=typeof(Regex).Assembly.GetType("System.Text.RegularExpressions.RegexCharClass")!;
                var table=(string[][])type.GetField("s_propTable",System.Reflection.BindingFlags.NonPublic|System.Reflection.BindingFlags.Static)!.GetValue(null)!;
                result=table.Select(row=>new {name=row[0],units=row[1].Select(character=>(int)character).ToArray()}).ToArray();break;
            }
            case "configFile": {
                var path=Path.GetTempFileName();
                try {
                    File.WriteAllBytes(path,Convert.FromBase64String((string)input["bytes"]!));
                    var config=GitHub.Runner.Sdk.IOUtil.LoadObject<IssueMatchersConfig>(path);
                    config?.Validate();result=config?.Matchers.Select(matcher=>matcher.Owner).ToArray();
                } finally { File.Delete(path); }
                break;
            }
            case "configText": {
                var config=JsonConvert.DeserializeObject<IssueMatchersConfig>((string)input["text"]!);
                config?.Validate();result=config?.Matchers.Select(matcher=>matcher.Owner).ToArray();break;
            }
            case "timespan": {
                var success=TimeSpan.TryParse((string?)input["value"],System.Globalization.CultureInfo.InvariantCulture,out var value);
                result=new {success,ticks=success?value.Ticks:(long?)null};break;
            }
            case "regex": {
                var regex=new Regex((string)input["pattern"]!,RegexOptions.CultureInvariant|RegexOptions.ECMAScript,TimeSpan.FromSeconds(1));
                var match=regex.Match((string)input["line"]!);
                result=new { matched=match.Success, groups=match.Success?match.Groups.Cast<Group>().Select(group=>group.Value).ToArray():null };break;
            }
            case "matcher": {
                var config=input["config"]!.ToObject<IssueMatchersConfig>()!;config.Validate();
                var matcher=new IssueMatcher(config.Matchers.Single(),TimeSpan.FromSeconds(1));
                result=input["lines"]!.Values<string>().Select(text=>matcher.Match(text)).Select(match=>match==null?null:new {
                    file=match.File, line=match.Line, column=match.Column, severity=match.Severity,code=match.Code,message=match.Message,fromPath=match.FromPath
                }).ToArray();break;
            }
            case "command": {
                var names=new HashSet<string>(new[]{"add-mask","add-matcher","add-path","debug","echo","endgroup","error","group","notice","remove-matcher","save-state","set-env","set-output","stop-commands","warning"},StringComparer.OrdinalIgnoreCase);
                ActionCommand command;
                if(ActionCommand.TryParseV2((string)input["line"]!,names,out command)||ActionCommand.TryParse((string)input["line"]!,names,out command))
                    result=new { name=command.Command.ToLowerInvariant(),data=command.Data,properties=command.Properties };
                break;
            }
            default: throw new InvalidOperationException("Unknown matcher probe operation");
        }
        Console.WriteLine(JsonConvert.SerializeObject(new {ok=true,result}));
    } catch(Exception error) {Console.WriteLine(JsonConvert.SerializeObject(new {ok=false,error=error.GetType().Name,message=error.Message}));}
}
