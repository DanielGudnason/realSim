export const meta = {
  name: 'spec-to-implementation',
  description:
    'Plan a Rust implementation from a spec, gate the plan on an architecture review (rejection blocks with questions for the human), then run up to three implement-and-review rounds that stop early only when the architecture, code and test reviewers all approve.',
  whenToUse:
    'Implementing a spec in docs/specs/ end to end. Run with args {"spec": "docs/specs/<spec>.md"}. After a blocked plan review, answer the questions and rerun with {"spec": "...", "answers": "..."}.',
  phases: [
    { title: 'Plan', detail: 'planner writes docs/plans/<spec>.plan.md from the spec' },
    { title: 'Plan review', detail: 'architecture review of the plan; rejection blocks with questions for the human' },
    { title: 'Round 1', detail: 'implement the plan, then architecture, code and test reviews in parallel' },
    { title: 'Round 2', detail: 'address the findings, then the three reviews again' },
    { title: 'Round 3', detail: 'address the findings, then the final three reviews' },
  ],
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

const MAX_ROUNDS = 3

const input = typeof args === 'string' ? { spec: args } : (args ?? {})
if (!input.spec) {
  return {
    status: 'error',
    message: 'No spec given. Run with args {"spec": "docs/specs/<spec>.md"}, optionally with "answers" after a blocked plan review.',
  }
}

const spec = input.spec
const stem = spec.split('/').pop().replace(/\.[^.]+$/, '')
const planPath = input.planPath ?? `docs/plans/${stem}.plan.md`
const reviewPath = input.reviewPath ?? planPath.replace(/(\.plan)?\.md$/, '.plan-review.md')

const SKILL_PATHS = {
  'rust-implementation':
    '.claude/skills/rust-implementation/SKILL.md (quality gate: .claude/skills/rust-implementation/scripts/check.sh)',
  'rust-testing': '.claude/skills/rust-testing/SKILL.md',
  'rust-architecture-review':
    '.claude/skills/rust-architecture-review/SKILL.md (inventory: .claude/skills/rust-architecture-review/scripts/scan.sh)',
}
const useSkills = (...names) =>
  `Use these project skills: invoke them with the Skill tool if you have it, otherwise read the files ` +
  `(where a skill says \${CLAUDE_SKILL_DIR}, read it as that skill's directory):\n` +
  names.map(n => `- ${n}: ${SKILL_PATHS[n]}`).join('\n')

// ---------------------------------------------------------------------------
// Schemas
// ---------------------------------------------------------------------------

const FINDING = {
  type: 'object',
  properties: {
    severity: { type: 'string', enum: ['critical', 'major', 'minor', 'nit'] },
    title: { type: 'string', description: 'short name; reuse the same title when re-reporting an unresolved finding' },
    location: { type: 'string', description: 'file:line, plan section or spec section' },
    problem: { type: 'string', description: 'what is wrong, concretely, with the evidence you saw' },
    recommendation: { type: 'string', description: 'the specific change to make' },
  },
  required: ['severity', 'title', 'location', 'problem', 'recommendation'],
  additionalProperties: false,
}

const PLAN_SCHEMA = {
  type: 'object',
  properties: {
    plan_path: { type: 'string' },
    summary: { type: 'string', description: 'at most five lines: approach, modules, milestones' },
    open_questions: {
      type: 'array',
      items: { type: 'string' },
      description: 'questions only the human can answer; also listed in the plan',
    },
  },
  required: ['plan_path', 'summary', 'open_questions'],
  additionalProperties: false,
}

const PLAN_REVIEW_SCHEMA = {
  type: 'object',
  properties: {
    verdict: { type: 'string', enum: ['accept', 'reject'] },
    summary: { type: 'string' },
    questions: {
      type: 'array',
      items: { type: 'string' },
      description: 'for the human; each answerable on its own, with options and a recommendation where possible. Empty when accepting.',
    },
    points: { type: 'array', items: FINDING, description: 'problems found in the plan' },
    amendments: {
      type: 'array',
      items: { type: 'string' },
      description: 'small corrections the implementer must apply; only when accepting',
    },
  },
  required: ['verdict', 'summary', 'questions', 'points', 'amendments'],
  additionalProperties: false,
}

const IMPL_SCHEMA = {
  type: 'object',
  properties: {
    summary: { type: 'string' },
    files_changed: { type: 'array', items: { type: 'string' } },
    plan_steps_done: { type: 'array', items: { type: 'string' } },
    plan_steps_remaining: { type: 'array', items: { type: 'string' }, description: 'each with the reason it is not done' },
    deviations: { type: 'array', items: { type: 'string' }, description: 'departures from the plan, each with its reason' },
    findings_addressed: { type: 'array', items: { type: 'string' }, description: 'previous-round finding titles and how each was resolved' },
    findings_disputed: { type: 'array', items: { type: 'string' }, description: 'previous-round finding titles not acted on, and the evidence why' },
    quality_gate_passed: { type: 'boolean' },
    quality_gate_summary: { type: 'string', description: 'the Summary block printed by check.sh' },
  },
  required: [
    'summary', 'files_changed', 'plan_steps_done', 'plan_steps_remaining', 'deviations',
    'findings_addressed', 'findings_disputed', 'quality_gate_passed', 'quality_gate_summary',
  ],
  additionalProperties: false,
}

const REVIEW_SCHEMA = {
  type: 'object',
  properties: {
    approved: { type: 'boolean', description: 'true only if there are no critical or major findings' },
    summary: { type: 'string' },
    findings: { type: 'array', items: FINDING },
  },
  required: ['approved', 'summary', 'findings'],
  additionalProperties: false,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const isBlocking = f => f.severity === 'critical' || f.severity === 'major'
const formatFindings = list =>
  list.length === 0
    ? '(none)'
    : list
        .map(f => `- [${f.reviewer ? `${f.reviewer}/` : ''}${f.severity}] ${f.title} (${f.location}): ${f.problem} Recommendation: ${f.recommendation}`)
        .join('\n')

const SEVERITY_SCALE =
  'Severity: critical = incorrect results, unsoundness or undefined behavior, a data race, a panic on valid input, ' +
  'or a failing quality gate. major = a spec requirement or acceptance criterion not met, an unjustified deviation ' +
  'from the accepted plan, or a problem that will cause bugs or costly rework. minor = a local weakness that is cheap ' +
  'to fix. nit = polish.'

// ---------------------------------------------------------------------------
// Phase 1: plan
// ---------------------------------------------------------------------------

log(`Spec ${spec} -> plan ${planPath}`)
phase('Plan')

const revision = input.answers
  ? `
This is a revision. An earlier plan at ${planPath} was rejected; the review is at ${reviewPath} (either file may be
missing if this is the first run). The human answered the review's questions:
<answers>
${input.answers}
</answers>
Revise the plan so it resolves every review point and reflects these answers. Record each answer as a decision in
the relevant section of the plan.
`
  : ''

const plan = await agent(
  `You are the planner. Write an implementation plan for a spec in this Rust repository. Do not write any Rust code.

Spec: ${spec}
Write the plan as markdown to: ${planPath} (create the directory if needed; overwrite any earlier version).
${revision}
Read the whole spec and the current code (Cargo.toml, src/). The plan must be implementable to the standards of the
project skills, so read them first.
${useSkills('rust-implementation', 'rust-testing', 'rust-architecture-review')}

The plan must contain these sections, in this order:
1. Scope: what will be built, and what the spec puts out of scope.
2. Architecture: each module with its single responsibility and the dependency direction between modules. For each
   module, the key types and public signatures as Rust code, not prose. Show ownership: who owns each array, and
   what is borrowed where.
3. Data flow through initialization and one simulation step, following the spec's simulation flow.
4. Error handling: the error types per module and every constraint each one validates, including the stability
   condition and all parameter ranges in the spec.
5. Future extensions: the code is single-threaded now. State what keeps the design open for the spec's listed future
   extensions (real-time playback, parallel processing, multiple excitations) without building them.
6. Dependencies: each crate and version to add, with its reason. Crates the spec names are included. Nothing that is
   not listed here may be added later.
7. Test plan: a table that maps EVERY acceptance criterion in the spec to the test(s) that verify it: test name,
   level, technique, and the tolerance with its justification. Mark criteria that need a human (for example opening
   files in a DAW) as manual, and give the manual check to perform.
8. Implementation steps: an ordered list of small steps, each ending in a state where the quality gate passes.
9. Risks, each with its mitigation.
10. Open questions: only ambiguities in the spec that would change the design. Resolve minor ambiguities yourself and
    record the decision in the relevant section instead of asking.

Return the plan path, a short summary and the open questions.`,
  { label: 'planner', phase: 'Plan', schema: PLAN_SCHEMA },
)

if (!plan) {
  return { status: 'error', spec, plan_path: planPath, message: 'The planner returned no result.' }
}

// ---------------------------------------------------------------------------
// Phase 2: plan review (the gate)
// ---------------------------------------------------------------------------

phase('Plan review')

const review = await agent(
  `You are the plan gate. Review the implementation plan at ${plan.plan_path} for the spec ${spec}. Read the spec in
full and the current code. Do not modify any code, the spec or the plan.
${useSkills('rust-architecture-review', 'rust-testing')}
Apply the architecture review skill in its design-document mode.

Accept the plan only if all of these hold:
- Every acceptance criterion in the spec maps to planned work and to at least one test, or to an explicit manual check.
- Module boundaries, ownership and data flow match the spec's architecture, and the signatures are concrete enough to
  implement without guessing.
- The numerical method, stability condition, initial and boundary conditions match the spec, with no index or sign
  errors. Check the equations yourself.
- Error handling validates every constraint the spec names.
- The design stays open for the spec's future extensions without building them.
- Dependencies are justified, and the steps are ordered so each one ends with a passing quality gate.
- No open question remains that would change the design.

Reject if any of these fail in a way that matters, or if anything needs a decision only the human can make. When you
reject, write questions the human can answer directly, with options and your recommendation where you can, and list
the problems as points with severities. When you accept, the questions list must be empty; list small corrections the
implementer should apply as amendments. Anything larger than a small correction is a reason to reject.
${SEVERITY_SCALE}

Write the review as markdown to ${reviewPath} (overwrite any earlier version): verdict, summary, questions, points
and amendments. Then return the same content as structured output.`,
  { label: 'plan review', phase: 'Plan review', schema: PLAN_REVIEW_SCHEMA },
)

if (!review) {
  return { status: 'error', spec, plan_path: plan.plan_path, message: 'The plan reviewer returned no result.' }
}

// The verdict is checked in code too: blocking points or open questions mean the plan is not accepted,
// whatever the reviewer's verdict says.
const blockingPoints = review.points.filter(isBlocking)
const accepted = review.verdict === 'accept' && blockingPoints.length === 0 && review.questions.length === 0
if (review.verdict === 'accept' && !accepted) {
  log('The plan reviewer said accept, but listed blocking points or open questions; treating the plan as rejected.')
}

if (!accepted) {
  log(`Plan rejected: ${review.questions.length} question(s), ${blockingPoints.length} blocking point(s). Review: ${reviewPath}`)
  return {
    status: 'blocked',
    spec,
    plan_path: plan.plan_path,
    review_path: reviewPath,
    summary: review.summary,
    questions: review.questions,
    points: review.points,
    next_step:
      `Answer the questions (and update the spec if it should change), then rerun this workflow with ` +
      `args {"spec": "${spec}", "answers": "<your answers>"}.`,
  }
}

log(`Plan accepted with ${review.amendments.length} amendment(s).`)

// ---------------------------------------------------------------------------
// Phase 3: implementation rounds
// ---------------------------------------------------------------------------

const IMPLEMENTER_RULES = `${useSkills('rust-implementation', 'rust-testing')}

Rules:
- Spec: ${spec}. Accepted plan: ${plan.plan_path}. Plan review with amendments: ${reviewPath}. Do not edit the spec,
  the plan or the review. If the plan is wrong, depart from it and record the departure, with the reason, as a deviation.
- Dependencies listed in the plan are approved. Do not add any other dependency; if you need one, record it as a
  deviation instead.
- If cargo can't reach the network, retry with --offline, because the crates may already be in the local registry
  cache. If they aren't, stop and report it. Never vendor or reimplement a crate to work around it.
- Write tests alongside the code, following the plan's test plan.
- Before finishing, run the quality gate (.claude/skills/rust-implementation/scripts/check.sh --fix) until it passes,
  or until you can say exactly why it can't.
- Do not commit. Leave all changes in the working tree.
- Report accurately. Reviewers check every claim against the code.`

const implementPrompt = (round, previous) =>
  round === 1
    ? `You are the implementer. Implement the accepted plan, working through its steps in order.

Apply these amendments from the plan review:
${review.amendments.length ? review.amendments.map(a => `- ${a}`).join('\n') : '(none)'}

${IMPLEMENTER_RULES}`
    : `You are the implementer, in round ${round} of ${MAX_ROUNDS}. The working tree already contains the earlier
rounds' work. Continue from it; do not start over.

Three reviewers (architecture, code, tests) reviewed the previous round. Their findings:
${formatFindings(previous)}

Fix every critical and major finding. Fix minor findings and nits when the fix is cheap and safe. If you believe a
finding is wrong, don't act on it: explain why in findings_disputed, with evidence, so the reviewers can re-check it.
Also complete any plan steps that are still outstanding.

${IMPLEMENTER_RULES}`

const REVIEWERS = [
  {
    key: 'architecture',
    skills: ['rust-architecture-review'],
    mandate:
      `You are the architecture adequacy reviewer. Judge whether the implementation as it now stands realizes the ` +
      `accepted plan and the spec's architecture: module boundaries and dependency direction, ownership and borrowing ` +
      `of the physical state, the split between the simulation (when excitation happens) and the excitation (how energy ` +
      `is introduced), the error types, and readiness for the spec's future extensions. Run the architecture skill's ` +
      `scan script for an inventory. A departure from the plan is a finding unless the implementer's report justifies ` +
      `it and the justification holds. Leave line-level code quality and test adequacy to the other reviewers.`,
  },
  {
    key: 'code',
    skills: ['rust-implementation'],
    mandate:
      `You are the code reviewer. Judge correctness and quality against the spec and the implementation skill: ` +
      `numerical correctness (the update equation, the first timestep, boundary handling, transduction formulas and ` +
      `timing, normalization), error handling and panics, ownership and buffer reuse, unsafe code and concurrency ` +
      `safety, naming and documentation, and anything that will make the code hard to change. Run the quality gate ` +
      `yourself (.claude/skills/rust-implementation/scripts/check.sh); a failing gate is a critical finding. Leave ` +
      `overall architecture and test adequacy to the other reviewers.`,
  },
  {
    key: 'tests',
    skills: ['rust-testing'],
    mandate:
      `You are the test reviewer. Judge whether the tests prove the spec. Check every acceptance criterion in the spec ` +
      `against the test that claims to cover it, and decide whether that test would actually fail if the behavior ` +
      `broke: expected values from an independent source (no tautological tests), justified float tolerances, error ` +
      `paths covered, deterministic. Run the tests. A criterion without an adequate test is a major finding. Criteria ` +
      `that need a human must be listed as manual checks, not faked. Leave production-code quality and architecture to ` +
      `the other reviewers.`,
  },
]

const reviewPrompt = (reviewer, round, implementation, previous) => {
  const mine = previous.filter(f => f.reviewer === reviewer.key)
  return `${reviewer.mandate}

Spec: ${spec}
Accepted plan: ${plan.plan_path}. Plan review with amendments: ${reviewPath}.
This is review round ${round} of at most ${MAX_ROUNDS}. Review the working tree as it is now. Do not modify any files.
${useSkills(...reviewer.skills)}

The implementer reported the following. Treat it as a claim to check, not as evidence:
${JSON.stringify(implementation, null, 2)}
${
  mine.length
    ? `\nYour findings from the previous round. Verify each one; if it is not resolved, report it again with the same title.
If the implementer disputed it, weigh their evidence:\n${formatFindings(mine)}\n`
    : ''
}
${SEVERITY_SCALE}
Set approved to true only if you have no critical or major findings. Every finding needs a location and concrete
evidence: re-read the code before reporting it. Prefer a few well-evidenced findings to many speculative ones.`
}

const rounds = []
let previous = []
let allApproved = false

for (let round = 1; round <= MAX_ROUNDS && !allApproved; round++) {
  const ph = `Round ${round}`
  phase(ph)

  const implementation = await agent(implementPrompt(round, previous), {
    label: `round ${round}: implement`,
    phase: ph,
    schema: IMPL_SCHEMA,
  })
  if (!implementation) {
    log(`Round ${round}: the implementer returned no result; stopping.`)
    rounds.push({ round, implementation: null, reviews: [] })
    break
  }

  // Barrier: the stop decision needs all three verdicts.
  const results = await parallel(
    REVIEWERS.map(r => () =>
      agent(reviewPrompt(r, round, implementation, previous), {
        label: `round ${round}: ${r.key} review`,
        phase: ph,
        schema: REVIEW_SCHEMA,
      }),
    ),
  )

  // Approval is checked in code: a missing result, or any critical or major finding, means not approved.
  const reviews = REVIEWERS.map((r, i) => {
    const res = results[i]
    if (!res) {
      return { reviewer: r.key, approved: false, summary: 'The reviewer returned no result; counted as not approved.', findings: [] }
    }
    const blockers = res.findings.filter(isBlocking).length
    if (res.approved && blockers > 0) {
      log(`Round ${round}: the ${r.key} reviewer approved but reported ${blockers} blocking finding(s); counted as not approved.`)
    }
    return { reviewer: r.key, approved: res.approved && blockers === 0, summary: res.summary, findings: res.findings }
  })

  allApproved = reviews.every(r => r.approved)
  previous = reviews.flatMap(r => r.findings.map(f => ({ reviewer: r.reviewer, ...f })))
  rounds.push({ round, implementation, reviews })

  log(
    `Round ${round}: ` +
      reviews
        .map(r => `${r.reviewer} ${r.approved ? 'approved' : `requested changes (${r.findings.filter(isBlocking).length} blocking)`}`)
        .join(', '),
  )
}

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

const last = rounds[rounds.length - 1]
return {
  status: allApproved ? 'approved' : 'not_approved',
  spec,
  plan_path: plan.plan_path,
  review_path: reviewPath,
  plan_summary: plan.summary,
  plan_amendments: review.amendments,
  rounds_run: rounds.length,
  stopped_early: allApproved && rounds.length < MAX_ROUNDS,
  quality_gate_passed: last?.implementation?.quality_gate_passed ?? false,
  outstanding_findings: last ? last.reviews.flatMap(r => r.findings.map(f => ({ reviewer: r.reviewer, ...f }))) : [],
  rounds,
}
