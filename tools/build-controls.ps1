$ErrorActionPreference='Stop'
Push-Location "$PSScriptRoot/.."
try {
 # /codepage:65001 so the Chinese UI strings (UTF-8 source, no BOM) compile correctly
 & "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe" /nologo /codepage:65001 /target:winexe /optimize+ /out:dist\MinuoRadioControls.exe /resource:assets\netease-wheel.png,wheel.png tools\MinuoRadioControls.cs
 if($LASTEXITCODE){throw 'Error al compilar el panel / control panel build failed'}
}finally{Pop-Location}
