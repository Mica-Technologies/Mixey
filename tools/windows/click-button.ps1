param([int]$ProcessId, [string]$Name)
# Presses a button in a window by its accessible name (WebView2 exposes the page to UI Automation).
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = [System.Windows.Automation.AutomationElement]::RootElement
$procCond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ProcessIdProperty), $ProcessId
$window = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $procCond)
if (-not $window) { throw "no window for process $ProcessId" }
$typeCond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::Button)
$button = $null
for ($i = 0; $i -lt 20 -and -not $button; $i++) {
  # MUI puts a zero-width space before icon buttons' labels; compare without it.
  $button = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $typeCond) |
    Where-Object { $_.Current.Name.Replace([string][char]0x200B, '').Trim() -eq $Name } |
    Select-Object -First 1
  if (-not $button) { Start-Sleep -Milliseconds 500 }
}
if (-not $button) { throw "no button named '$Name'" }
$pattern = $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
$pattern.Invoke()
"pressed '$Name'"
