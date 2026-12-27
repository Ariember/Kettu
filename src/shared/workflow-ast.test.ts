import { describe, expect, it } from 'vitest'
import {
  addParallelSplit,
  defaultWorkflowYaml,
  inspectWorkflowYaml,
  locateWorkflowProblem,
  moveWorkflowStep,
  patchWorkflowStep,
  planWorkflowStepMove,
} from './workflow-ast'

describe('step moves that would break an arrow (#9374)', () => {
  const split = addParallelSplit(defaultWorkflowYaml(), 'plan').yaml
  const idsOf = (yaml: string) => inspectWorkflowYaml(yaml).view!.steps.map((s) => s.id)
  const problemsOf = (yaml: string) => inspectWorkflowYaml(yaml).view!.problems

  it('refuses to move the start of a split past its branches, from either side', () => {
    expect(idsOf(split)).toEqual(['plan', 'implement', 'branch-1', 'review'])
    const block = { reason: 'parallel', stepName: 'Design & Contract' }
    expect(planWorkflowStepMove(split, 'plan', 1)).toEqual({ yaml: split, block })
    expect(planWorkflowStepMove(split, 'implement', -1)).toEqual({ yaml: split, block })
    expect(moveWorkflowStep(split, 'plan', 1)).toBe(split)
  })

  it('still swaps parallel branches and steps in a row', () => {
    const swapped = moveWorkflowStep(split, 'implement', 1)
    expect(idsOf(swapped)).toEqual(['plan', 'branch-1', 'implement', 'review'])
    expect(problemsOf(swapped)).toEqual([])
    const row = moveWorkflowStep(defaultWorkflowYaml(), 'plan', 1)
    expect(idsOf(row)).toEqual(['implement', 'plan', 'review'])
    expect(problemsOf(row)).toEqual([])
  })

  it('counts only the problems the move adds', () => {
    let broken = patchWorkflowStep(split, 'implement', { prompt: '' })
    broken = patchWorkflowStep(broken, 'branch-1', { name: '' })
    expect(problemsOf(broken)).toHaveLength(2)
    expect(planWorkflowStepMove(broken, 'implement', 1).block).toBeNull()
    expect(planWorkflowStepMove(broken, 'branch-1', -1).block).toBeNull()
    expect(planWorkflowStepMove(broken, 'plan', 1).block?.reason).toBe('parallel')
  })

  it('leaves the ends of the list alone', () => {
    expect(planWorkflowStepMove(split, 'plan', -1)).toEqual({ yaml: split, block: null })
    expect(planWorkflowStepMove(split, 'review', 1)).toEqual({ yaml: split, block: null })
  })
})

describe('finding a problem in the YAML (#9375)', () => {
  const lineAt = (yaml: string, at: string) => {
    const offset = locateWorkflowProblem(yaml, at)
    if (offset === null) return null
    const start = yaml.lastIndexOf('\n', offset - 1) + 1
    const end = yaml.indexOf('\n', offset)
    return yaml.slice(start, end < 0 ? undefined : end).trim()
  }
  const FLOW = `format: 2
name: Flow
steps:
# - id: not-a-step
- name: First
  prompt: |
    Write this list:
    - id: fake
      prompt: also fake
  id: first
  next: second
- # the second step
  id: second
  prompt: '' # nothing yet
  name: Second
  branches:
    - label: Good
      end: done
    - to: first
      limit: 99
      label: Again
  options:
    review_of: [first]
    tools:
      mcp:
        - one
        - bad name
- { name: Third, id: third, next: done }
`

  it('follows the parsed steps whatever the order of the fields', () => {
    expect(lineAt(FLOW, 'steps[0].prompt')).toBe('prompt: |')
    expect(lineAt(FLOW, 'steps[0].id')).toBe('id: first')
    expect(lineAt(FLOW, 'steps[1].prompt')).toBe("prompt: '' # nothing yet")
    expect(lineAt(FLOW, 'steps[1]')).toBe('id: second')
    const reordered = defaultWorkflowYaml().replace(
      '- id: plan\n    name: Design & Contract',
      '- name: Design & Contract\n    id: plan',
    )
    const empty = patchWorkflowStep(reordered, 'implement', { prompt: '' })
    const [problem] = inspectWorkflowYaml(empty).view!.problems
    const offset = locateWorkflowProblem(empty, problem!.at)!
    expect(empty.slice(0, offset)).toContain('- id: implement')
    expect(empty.slice(0, offset)).not.toContain('- id: review')
  })

  it('reaches nested branches and options, under either path the checks use', () => {
    expect(lineAt(FLOW, 'steps[1].branches[1]')).toBe('- to: first')
    expect(lineAt(FLOW, 'steps[1].branches[1].limit')).toBe('limit: 99')
    expect(lineAt(FLOW, 'steps[1].outcomes[1].limit')).toBe('limit: 99')
    expect(lineAt(FLOW, 'steps[0].outcomes[0].to')).toBe('next: second')
    expect(lineAt(FLOW, 'steps[1].review_of')).toBe('review_of: [first]')
    expect(lineAt(FLOW, 'steps[1].options.tools.mcp[1]')).toBe('- bad name')
    expect(lineAt(FLOW, 'steps[1].tools.mcp[1]')).toBe('- bad name')
  })

  it('goes to the step when the field is missing', () => {
    expect(lineAt(FLOW, 'steps[2].prompt')).toBe('- { name: Third, id: third, next: done }')
    expect(lineAt(FLOW, 'steps[1].branches[0].limit')).toBe('id: second')
    expect(lineAt(FLOW, 'steps[0].options.role')).toBe('- name: First')
    expect(lineAt(FLOW, 'steps[9].prompt')).toBe('steps:')
    expect(lineAt(FLOW, 'description')).toBeNull()
  })

  it('does not throw on a file that does not parse', () => {
    for (const broken of ['', 'steps: [', 'a: 1\na: 2', '- 1\n- 2', 'steps:\n  - id: "x\n']) {
      expect(() => locateWorkflowProblem(broken, 'steps[0].prompt')).not.toThrow()
      expect(locateWorkflowProblem(broken, 'steps[0].prompt')).toBeNull()
      expect(() => locateWorkflowProblem(broken, 'yaml')).not.toThrow()
    }
    expect(lineAt('name: One\nname: Two\n', 'yaml')).toBe('name: Two')
  })
})
