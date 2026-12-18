using System;
using System.IO;
using System.Drawing;
using System.Windows.Forms;
using System.Runtime.InteropServices;
using System.Diagnostics;
using System.Threading;
using System.Linq;

class Badge:Form {
 protected override bool ShowWithoutActivation {get{return true;}}
 protected override CreateParams CreateParams {get{var p=base.CreateParams;p.ExStyle|=0x080000A0;return p;}}
 public Badge(){
  FormBorderStyle=FormBorderStyle.None;ShowInTaskbar=false;TopMost=true;
  TransparencyKey=Color.Lime; BackColor=Color.FromArgb(23,23,30);
  BackgroundImage=Image.FromStream(typeof(Badge).Assembly.GetManifestResourceStream("wheel.png"));
  BackgroundImageLayout=ImageLayout.Zoom;
 }
}
class PanelRadio:Form {
 [DllImport("user32.dll")]static extern bool SetProcessDPIAware();
 [DllImport("user32.dll")]static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")]static extern int GetWindowThreadProcessId(IntPtr w,out int pid);
 [DllImport("user32.dll")]static extern bool GetClientRect(IntPtr w,out Rectangle r);
 [DllImport("user32.dll")]static extern bool ClientToScreen(IntPtr w,ref Point p);
 static readonly int[] defaults={116,221,219,220,118,33,34,0,1,2,3,4,5};
 readonly string file=Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"minuo_radio_controls.json");
 int[] data=(int[])defaults.Clone();
 string[] labels={"打开菜单","下一首","上一首","暂停 / 播放","随机播放","音量加","音量减"};
 string[] buttons={"圆圈","方块","三角","R1","上","下"};
 Button[] keys=new Button[7];
 ComboBox[] pads=new ComboBox[6];
 Color pink=Color.FromArgb(200,18,22);
 Label info;
 int capture=-1,pid;
 bool wheel;
 Badge badge=new Badge();
 Label TextAt(string s,int x,int y,int w){
  var l=new Label{Text=s,Location=new Point(x,y),Size=new Size(w,30),TextAlign=ContentAlignment.MiddleLeft};Controls.Add(l);return l;
 }
 Button Btn(string s,int x,int y,int w){
  var b=new Button{Text=s,Location=new Point(x,y),Size=new Size(w,31),BackColor=Color.FromArgb(51,51,64),FlatStyle=FlatStyle.Flat};
  b.FlatAppearance.BorderSize=0;Controls.Add(b);return b;
 }
 void LoadData(){
  data=(int[])defaults.Clone();
  try{var v=File.ReadAllText(file).Trim().Trim('[',']').Split(',').Select(int.Parse).ToArray();
   if(v.Length==13 && v.Take(7).All(x=>x>0&&x<255)&&v.Take(7).Distinct().Count()==7&&v.Skip(7).OrderBy(x=>x).SequenceEqual(defaults.Skip(7)))data=v;
  }catch(IOException){}
  catch(FormatException){}
  catch(OverflowException){}
  RefreshKeys();
 }
 void RefreshKeys(){
  for(int i=0;i<7;i++){
   int v=data[i];keys[i].Text=capture==i?"按键…":v==5?"鼠标 4":v==6?"鼠标 5":v==219?"[":v==221?"]":v==220?"\\":v==33?"Page Up":v==34?"Page Down":((Keys)v).ToString();
   keys[i].BackColor=capture==i?pink:Color.FromArgb(51,51,64);
   if(i<6)pads[i].SelectedIndex=data[i+7];
  }
 }
 void Assign(int code){
  if(capture<0)return;
  if(code==27){capture=-1;RefreshKeys();return;}
  if(new[]{16,17,18,91,92,160,161,162,163,164,165}.Contains(code)||code<1||code>254)return;
  int old=Array.IndexOf(data,code,0,7);
  if(old>=0)data[old]=data[capture];
  data[capture]=code;capture=-1;RefreshKeys();info.Text="点击“保存”应用修改。";
 }
 protected override bool ProcessCmdKey(ref Message msg,Keys kd){
  int code=(int)(kd&Keys.KeyCode);
  if(capture>=0){Assign(code);return true;}
  if(code==27||code==data[0]){Dismiss();return true;}
  return base.ProcessCmdKey(ref msg,kd);
 }
 void Dismiss(){capture=-1;if(pid==0)Close();else Hide();}
 void SaveData(){
  try{
   string tmp=file+".tmp";
   File.WriteAllText(tmp,"["+string.Join(",",data)+"]");
   if(File.Exists(file))File.Replace(tmp,file,null);else File.Move(tmp,file);
   Dismiss();
  }catch(Exception ex){info.Text=ex.Message;}
 }
 void UpdateBadge(){
  IntPtr w=GetForegroundWindow();int id;GetWindowThreadProcessId(w,out id);
  Rectangle r;Point p=Point.Empty;
  if(!wheel||Visible||id!=pid||!GetClientRect(w,out r)||!ClientToScreen(w,ref p)||r.Height<300){badge.Hide();return;}
  double scale=Math.Min(r.Width/1920.0,r.Height/1080.0);
  int size=(int)(106*scale);
  badge.SetBounds(p.X+(r.Width-size)/2,p.Y+(int)((r.Height-1080*scale)/2+37*scale),size,size);
  if(!badge.Visible)badge.Show();
 }
 public PanelRadio(int owner){
  pid=owner;Text="VI Radio  ·  网易云音乐";TopMost=true;FormBorderStyle=FormBorderStyle.FixedDialog;MaximizeBox=MinimizeBox=false;
  StartPosition=FormStartPosition.CenterScreen;Font=new Font("Microsoft YaHei UI",9,FontStyle.Regular);BackColor=Color.FromArgb(25,25,33);ForeColor=Color.White;ClientSize=new Size(460,464);
  TextAt("网易云音乐    /    控制设置",20,14,420).Font=new Font("Microsoft YaHei UI",14,FontStyle.Bold);
  TextAt("动作",20,55,130);TextAt("键盘 / 鼠标",165,55,125);TextAt("←  +  手柄",301,55,145);
  for(int i=0;i<7;i++){
   int j=i,y=90+i*39;TextAt(labels[i],20,y,145);
   keys[i]=Btn("",164,y,121);keys[i].Click+=(s,e)=>{capture=j;RefreshKeys();info.Text="按一个键，或鼠标 4 / 5 键。Esc 取消。";};
   keys[i].MouseDown+=(s,e)=>{if(e.Button==MouseButtons.XButton1)Assign(5);if(e.Button==MouseButtons.XButton2)Assign(6);};
   if(i==0)continue;
   var cb=new ComboBox{DropDownStyle=ComboBoxStyle.DropDownList,Location=new Point(302,y+3),Width=137};
   cb.Items.AddRange(buttons);Controls.Add(cb);pads[i-1]=cb;
   cb.SelectionChangeCommitted+=(s,e)=>{int k=Array.IndexOf(data,cb.SelectedIndex,7);data[k]=data[j+6];data[j+6]=cb.SelectedIndex;RefreshKeys();};
  }
  info=TextAt("F5 同时也是 VODKA 的步行模式切换键。",20,363,425);info.ForeColor=Color.LightPink;
  Btn("恢复默认",20,411,125).Click+=(s,e)=>{data=(int[])defaults.Clone();capture=-1;RefreshKeys();};
  Btn("取消",198,411,110).Click+=(s,e)=>Dismiss();
  var save=Btn("保存",317,411,122);save.BackColor=pink;save.Click+=(s,e)=>SaveData();
  LoadData();
  FormClosing+=(s,e)=>{if(pid!=0&&e.CloseReason==CloseReason.UserClosing){e.Cancel=true;Hide();capture=-1;}};
  if(pid==0)return;
  var timer=new System.Windows.Forms.Timer{Interval=50};timer.Tick+=(s,e)=>UpdateBadge();timer.Start();
  var handle=Handle;
  new Thread(()=>{string line;while((line=Console.ReadLine())!=null){string a=line;BeginInvoke((Action)(()=>{
    if(a=="menu"){LoadData();Show();Activate();}
    else {wheel=a=="show";UpdateBadge();}
   }));}BeginInvoke((Action)(()=>Application.ExitThread()));}){IsBackground=true}.Start();
 }
 [STAThread]static void Main(string[] args){
  SetProcessDPIAware();Application.EnableVisualStyles();
  int pid=args.Length==0?0:int.Parse(args[0]);var form=new PanelRadio(pid);
  if(pid==0)Application.Run(form);else Application.Run();
 }
}

