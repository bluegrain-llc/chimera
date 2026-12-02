using System.Reflection;
using GitHub.Runner.Common;
using GitHub.Runner.Worker;
using Newtonsoft.Json.Linq;

public static class EnvFileProbe
{
    public static object Run(JObject input)
    {
        var directory=Path.Combine(Path.GetTempPath(),"chimera-env-probe-"+Guid.NewGuid());
        Directory.CreateDirectory(directory);
        try
        {
            var context=DispatchProxy.Create<IExecutionContext,SummaryContextProxy>();
            ((SummaryContextProxy)(object)context).Global=new GlobalContext();
            var file=Path.Combine(directory,"command");
            var mode=(string?)input["mode"];
            if(mode=="parent-file") { File.WriteAllText(file,"not a directory"); file=Path.Combine(file,"command"); }
            else if(mode=="directory") Directory.CreateDirectory(file);
            else if(mode!="missing") File.WriteAllBytes(file,Convert.FromBase64String((string)input["bytes"]!));
            var pairs=new List<object>();
            string? error=null;
            string? errorType=null;
            try
            {
                foreach(var pair in new EnvFileKeyValuePairs(context,file))
                    pairs.Add(new{key=pair.Key,value=pair.Value});
            }
            catch(Exception exception)
            {
                error=exception.Message.Replace(directory,"<ROOT>");
                errorType=exception.GetType().Name;
            }
            return new{pairs,error,errorType};
        }
        finally { Directory.Delete(directory,true); }
    }
}
