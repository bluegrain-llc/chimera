using System.Reflection;
using System.Security.Cryptography;
using GitHub.DistributedTask.WebApi;
using GitHub.Runner.Common;
using GitHub.Runner.Worker;
using Newtonsoft.Json.Linq;

public static class SummaryProbe
{
    public static object Run(JObject input)
    {
        var directory=Path.Combine(Path.GetTempPath(),"chimera-summary-probe-"+Guid.NewGuid());
        Directory.CreateDirectory(directory);
        try
        {
            using var host=new HostContext("Worker",Path.Combine(directory,"probe.log"));
            foreach(var mask in input["masks"]?.Values<string>()??Enumerable.Empty<string>())
                host.SecretMasker.AddValue(mask);
            foreach(var regex in input["regexes"]?.Values<string>()??Enumerable.Empty<string>())
                host.SecretMasker.AddRegex(regex);
            var variables=new Dictionary<string,VariableValue>();
            if((bool?)input["results"]==true)
                variables["system.github.results_endpoint"]=new VariableValue("https://results.example.invalid/",false);
            var context=DispatchProxy.Create<IExecutionContext,SummaryContextProxy>();
            var proxy=(SummaryContextProxy)(object)context;
            proxy.Context=context;
            proxy.DirectoryPath=directory;
            proxy.Global=new GlobalContext{Variables=new Variables(host,variables)};
            proxy.Embedded=(bool?)input["embedded"]??false;
            var file=Path.Combine(directory,"summary");
            var mode=(string?)input["mode"];
            if(mode=="directory") Directory.CreateDirectory(file);
            else if(mode!="missing") File.WriteAllBytes(file,Convert.FromBase64String((string)input["bytes"]!));
            if(mode=="scrubbed-directory") Directory.CreateDirectory(file+"-scrubbed");
            var processor=new CreateStepSummaryCommand();
            processor.Initialize(host);
            processor.ProcessCommand(context,file,null);
            return new{queued=proxy.Queued,issues=proxy.Issues,result=proxy.Result};
        }
        finally { Directory.Delete(directory,true); }
    }
}

public class SummaryContextProxy : DispatchProxy
{
    public IExecutionContext Context=null!;
    public GlobalContext Global=null!;
    public bool Embedded;
    public string DirectoryPath="";
    public TaskResult? Result;
    public List<object> Queued=new();
    public List<object> Issues=new();
    private static readonly Guid RecordId=Guid.Parse("11111111-1111-1111-1111-111111111111");
    private static readonly Guid EmbeddedId=Guid.Parse("22222222-2222-2222-2222-222222222222");

    protected override object? Invoke(MethodInfo? method,object?[]? args)
    {
        switch(method!.Name)
        {
            case "get_Root":return Context;
            case "get_Global":return Global;
            case "get_IsEmbedded":return Embedded;
            case "get_Id":return RecordId;
            case "get_EmbeddedId":return EmbeddedId;
            case "get_Result":return Result;
            case "set_Result":Result=(TaskResult?)args![0];return null;
            case "AddIssue":
                var issue=(Issue)args![0]!;
                Issues.Add(new{type=issue.Type.ToString(),message=issue.Message.Replace(DirectoryPath,"<ROOT>")});return null;
            case "QueueAttachFile":
                Queued.Add(Snapshot("legacy",(string)args![1]!, (string)args[2]!, (string)args[0]!));return null;
            case "QueueSummaryFile":
                Queued.Add(Snapshot("results",(string)args![0]!, (string)args[1]!,args[2]!.ToString()!));return null;
            default:throw new InvalidOperationException("Unexpected summary context call: "+method.Name);
        }
    }

    private static object Snapshot(string channel,string name,string file,string identity)
    {
        var bytes=File.ReadAllBytes(file);
        return new{channel,name,identity,length=bytes.Length,sha256=Convert.ToHexString(SHA256.HashData(bytes)).ToLowerInvariant()};
    }
}
