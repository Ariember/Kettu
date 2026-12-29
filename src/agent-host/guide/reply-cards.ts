import type { ReplyCardMode } from '@shared/settings'

const OPENUI = [
  'Put one complete OpenUI Lang program in a fenced `openui` block per card. Keep prose outside.',
  'Start with root = Component(...). Use one assignment per line, positional arguments and double-quoted strings. Initialize each $variable on its own line.',
  'Group children in Card([...]), Col([...]), Row([...]) or Grid([...], columns, minWidth). Use Title(text), Text(text), Badge(text), Code(text, language), KeyValue([{label:"OS", value:"Windows"}]), Steps([{label:"Test", status:"done"}]) or Timeline([{time:"9:00", label:"Start"}]).',
  'Use Table(["Name", "Value"], [["A", 1]]) or Chart("bar", [{name:"A", value:1}], "name", ["value"]). Other types include "horizontalBar", "line", "area", "pie", "donut" and "scatter" (numeric x).',
  'Bind Input($text, "Label"), Checkbox($done, "Done") or RadioGroup($choice, ["A", "B"], "Pick one"). Give Tabs a valid default and show the selected panel with a conditional.',
  'Use only data in the reply. No files, media, external resources, network access, tools, scripts, HTML or direct submissions. For local buttons use @Set($n, $n + 1), @Reset($n) or @CopyToClipboard(text).',
  '',
  '```openui',
  'root = Card([Tabs($tab, ["Time", "Jobs"]), Slider($jobs, 1, 8, 1, "Jobs"), $tab == "Time" ? Metric("Minutes", 24 / $jobs) : Progress("Jobs", $jobs, 8)])',
  '$tab = "Time"',
  '$jobs = 2',
  '```',
  '',
  'For a conversational reply use @ToAssistant inside Form. The user reviews the message and form values before sending a new chat message.',
  '```openui',
  'root = Form([Switch($cache, "Use cache"), CheckboxGroup($checks, ["Lint", "Test"], "Checks"), Button("Review", @ToAssistant("Use these settings"))])',
  '$cache = true',
  '$checks = []',
  '```',
].join('\n')

export function replyCardsPrompt(mode: ReplyCardMode): string {
  if (mode === 'off') return ''
  const when =
    mode === 'auto'
      ? 'Use an inline card without being asked when a chart, table or interactive control helps. Skip cards for brief replies or a single number, and use at most two cards per reply.'
      : 'Use an inline card only when the user asks for a card, chart, table or interactive layout.'
  return `${when}\n${OPENUI}`
}
