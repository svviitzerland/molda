// Everything the program tells the page, and everything the page may ask.

const key = document.body.dataset.key;

// The key is in the page now, so it does not have to stay in the address.
if (location.search) history.replaceState(null, '', location.pathname);

export const molda = $state({
  map: null,
  /** `plan`, `apply` or nothing. */
  busy: null,
  /** What a person agreed to, by the id of the lock. */
  agreed: [],
  log: [],
  demo: document.body.dataset.demo === 'true',
});

export const WORD = {
  none: '',
  create: 'new',
  update: 'changed',
  replace: 'made again',
  delete: 'will be destroyed',
  unknown: 'not known before it runs',
};

const SHORT = {
  'Application Load Balancer': 'ALB',
  'Network Load Balancer': 'NLB',
  'Gateway Load Balancer': 'GWLB',
  'Classic Load Balancer': 'Load Balancer',
  'Elastic Load Balancing': 'Load Balancer',
  'Cloud Load Balancing': 'Load Balancer',
  'Simple Storage Service': 'S3',
  'Simple Queue Service': 'SQS',
  'Simple Notification Service': 'SNS',
  'Simple Email Service': 'SES',
  'Elastic Block Store': 'EBS',
  'Elastic Container Registry': 'ECR',
  'Elastic Container Service': 'ECS',
  'Elastic Kubernetes Service': 'EKS',
  'Key Management Service': 'KMS',
  'Certificate Manager': 'Certificate',
  'Identity and Access Management': 'IAM',
  'Database PostgreSQL Server': 'PostgreSQL',
  'Database MySQL Server': 'MySQL',
  'Log Analytics Workspace': 'Log Analytics',
  'Host in the inventory': 'Host',
  'Everybody outside': '',
};
/** The name under a tile, where there is no room for the long one. */
export function short(what) {
  const plain = what.replace(/^(Amazon|AWS|Azure) (?=\S)/, '');
  return SHORT[plain] ?? plain;
}

const path = (p) => `${p}?t=${key}`;

function say(line) {
  molda.log.push(line);
  if (molda.log.length > 400) molda.log.splice(0, molda.log.length - 400);
}

async function post(where, body) {
  try {
    const r = await fetch(path(where), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body ?? {}),
    });
    return { ok: r.ok, body: await r.json().catch(() => ({})) };
  } catch {
    say('Molda did not answer. The program may have stopped.');
    return { ok: false, body: {} };
  }
}

export function plan() {
  if (molda.map?.example) return example(molda.map.example, true);
  molda.agreed = [];
  say('Asking what would change.');
  return post('/api/plan');
}

export async function apply() {
  say('Running what was agreed.');
  const { ok, body } = await post('/api/apply');
  if (ok) return;
  say(body.error || 'It did not start.');
  for (const w of body.waiting || []) say(`Waiting for a yes on ${w}.`);
}

export async function agree(id) {
  // An example has nothing to run, so there is nobody to tell.
  if (!molda.map?.example) {
    const { ok } = await post('/api/approve', { id });
    if (!ok) return;
  }
  molda.agreed = molda.agreed.includes(id)
    ? molda.agreed.filter((x) => x !== id)
    : [...molda.agreed, id];
}

let asked = 0;
/** Show another example, on this page only. The last one pressed wins. */
export async function example(name, plan = false) {
  const turn = ++asked;
  const { ok, body } = await post('/api/example', { name, plan });
  if (!ok || turn !== asked) return;
  molda.agreed = [];
  molda.map = body;
  if (plan) say('This is what the example would change. Nothing was run.');
}

const events = new EventSource(path('/api/events'));
events.addEventListener('map', (e) => {
  // After a lost line the server starts over, but the example picked here stays.
  if (asked) return;
  molda.map = JSON.parse(e.data);
});
events.addEventListener('log', (e) => say(JSON.parse(e.data).line));
events.addEventListener('busy', (e) => {
  molda.busy = JSON.parse(e.data).what;
});
events.onerror = () => say('The map lost touch with Molda. The program may have stopped.');
