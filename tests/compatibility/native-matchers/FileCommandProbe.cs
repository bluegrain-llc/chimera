using System.Reflection;
using GitHub.DistributedTask.WebApi;
using GitHub.DistributedTask.Pipelines.ContextData;
using GitHub.Runner.Common;
using GitHub.Runner.Worker;
using Newtonsoft.Json.Linq;

public static class FileCommandProbe
{
    public static object Run(JObject input)
    {
        var directory=Path.Combine(Path.GetTempPath(),"chimera-files-probe-"+Guid.NewGuid());
        Directory.CreateDirectory(directory);
        var previousCulture=System.Globalization.CultureInfo.CurrentCulture;
        if(input.Property("culture")!=null) System.Globalization.CultureInfo.CurrentCulture=new System.Globalization.CultureInfo((string)input["culture"]!);
        try
        {
            using var host=new HostContext("Worker",Path.Combine(directory,"probe.log"));
            var global=new GlobalContext {
                PrependPath=input["initialPaths"]?.Values<string>().Select(value=>value!).ToList()??new(),
                EnvironmentVariables=input["initialEnv"]?.ToObject<Dictionary<string,string>>()??new Dictionary<string,string>(StringComparer.Ordinal),
                StepsContext=new StepsContext()
            };
            var actual=new GitHub.Runner.Worker.ExecutionContext();
            Set(actual,"Global",global);
            Set(actual,"ContextName",input.Property("contextName")!=null?(string?)input["contextName"]:"step");
            Set(actual,"ScopeName","");
            var expressionEnv=new CaseSensitiveDictionaryContextData();
            foreach(var pair in global.EnvironmentVariables) expressionEnv[pair.Key]=new StringContextData(pair.Value);
            foreach(var pair in input["declaredEnv"]?.ToObject<Dictionary<string,string>>()??new()) expressionEnv[pair.Key]=new StringContextData(pair.Value);
            actual.ExpressionValues["env"]=expressionEnv;
            var context=DispatchProxy.Create<IExecutionContext,FileContextProxy>();
            var proxy=(FileContextProxy)(object)context;
            proxy.Context=context;
            proxy.Global=global;
            proxy.DirectoryPath=directory;
            proxy.Actual=actual;
            proxy.Embedded=(bool?)input["embedded"]??false;
            var extensions=new List<IFileCommandExtension> {
                new AddPathFileCommand(),new SetEnvFileCommand(),new SaveStateFileCommand(),new SetOutputFileCommand()
            };
            foreach(var extension in extensions)
            {
                extension.Initialize(host);
                var file=Path.Combine(directory,extension.FilePrefix+"test");
                var value=input[extension.ContextName];
                if(value==null) continue;
                if(value.Type==JTokenType.Object && (string?)value["mode"]=="directory") Directory.CreateDirectory(file);
                else File.WriteAllText(file,(string)value!);
            }
            var manager=new FileCommandManager();
            var flags=BindingFlags.Instance|BindingFlags.NonPublic;
            typeof(FileCommandManager).GetField("_commandExtensions",flags)!.SetValue(manager,extensions);
            typeof(FileCommandManager).GetField("_fileCommandDirectory",flags)!.SetValue(manager,directory);
            typeof(FileCommandManager).GetField("_fileSuffix",flags)!.SetValue(manager,"test");
            manager.ProcessFiles(context,null);
            if((bool?)input["finalize"]==true)
            {
                typeof(GitHub.Runner.Worker.ExecutionContext).GetField("_record",flags)!.SetValue(actual,new TimelineRecord{Result=TaskResult.Succeeded});
                actual.Outcome=TaskResult.Failed;
                actual.UpdateGlobalStepsContext();
            }
            return new {
                paths=global.PrependPath,
                env=global.EnvironmentVariables,
                expressionEnv=actual.ExpressionValues["env"].ToJToken(),
                state=proxy.State,
                embeddedState=proxy.EmbeddedState.ToDictionary(pair=>pair.Key.ToString(),pair=>pair.Value),
                steps=global.StepsContext.GetScope("").ToJToken(),
                issues=proxy.Issues,
                commandResult=proxy.CommandResult?.ToString()
            };
        }
        finally { System.Globalization.CultureInfo.CurrentCulture=previousCulture; Directory.Delete(directory,true); }
    }

    private static void Set(object target,string property,object? value)
    {
        target.GetType().GetProperty(property)!.SetValue(target,value);
    }
}

public class FileContextProxy : SummaryContextProxy
{
    public GitHub.Runner.Worker.ExecutionContext Actual=null!;
    public Dictionary<string,string> State=new(StringComparer.OrdinalIgnoreCase);
    public Dictionary<Guid,Dictionary<string,string>> EmbeddedState=new();
    public TaskResult? CommandResult;

    protected override object? Invoke(MethodInfo? method,object?[]? args)
    {
        switch(method!.Name)
        {
            case "get_DeferredPrependPath":
            case "get_DeferredEnvironmentVariables":
            case "get_DeferredOutputs": return null;
            case "get_IntraActionState":return State;
            case "get_EmbeddedIntraActionState":return EmbeddedState;
            case "get_CommandResult":return CommandResult;
            case "set_CommandResult":CommandResult=(TaskResult?)args![0];return null;
            case "SetEnvContext":Actual.SetEnvContext((string)args![0]!, (string)args[1]!);return null;
            case "SetOutput":
                Actual.SetOutput((string)args![0]!, (string)args[1]!,out var reference);
                args[2]=reference;return null;
            default:return base.Invoke(method,args);
        }
    }
}
