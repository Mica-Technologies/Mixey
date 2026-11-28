param([int]$ProcessId, [string]$Label, [string]$Text)
# Types into a text field, found by its accessible name (its label), through UI Automation.
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = [System.Windows.Automation.AutomationElement]::RootElement
$procCond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ProcessIdProperty), $ProcessId
$window = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $procCond)
if (-not $window) { throw "no window for process $ProcessId" }
$typeCond = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::ControlTypeProperty), ([System.Windows.Automation.ControlType]::Edit)
$field = $null
for ($i = 0; $i -lt 20 -and -not $field; $i++) {
  $field = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $typeCond) |
    Where-Object { $_.Current.Name.Trim() -eq $Label } | Select-Object -First 1
  if (-not $field) { Start-Sleep -Milliseconds 500 }
}
if (-not $field) { throw "no text field labelled '$Label'" }
$field.SetFocus()
$pattern = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
$pattern.SetValue($Text)
"typed into '$Label'"
