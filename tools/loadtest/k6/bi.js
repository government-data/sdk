// bi.js: BI under load. Each VU signs in once as its own test person (core sign-in, SSO into
// Superset), then replays chart/data requests captured from the real dashboards (QUERIES, from
// bi/capture.mjs) one after another, like a person clicking through dashboards.
//   k6 run -e USERS=users.json -e QUERIES=queries.json -e VUS=10 -e DUR=3m [-e FORCE=1] bi.js
// FORCE=1 sets force=true (Superset's cache skipped: every chart goes to Trino).
import http from 'k6/http';
import { check, sleep } from 'k6';
import { Trend, Rate, Counter } from 'k6/metrics';

const BASE = __ENV.BASE; if (!BASE) throw new Error('set -e BASE=https://<domain>');
const users = JSON.parse(open(__ENV.USERS));
const queries = JSON.parse(open(__ENV.QUERIES));
const FORCE = __ENV.FORCE === '1';
const THINK = Number(__ENV.THINK || 1);

const chart = new Trend('chart_data', true);
const chartOk = new Rate('ok_chart');
const signin = new Trend('signin_total', true);
const s429 = new Counter('status_429');
const s5xx = new Counter('status_5xx');
const timeouts = new Counter('chart_timeouts');

export const options = {
  noCookiesReset: true,
  scenarios: {
    main: __ENV.STAGES
      ? { executor: 'ramping-vus', startVUs: 1, stages: JSON.parse(__ENV.STAGES), gracefulRampDown: '60s' }
      : { executor: 'constant-vus', vus: Number(__ENV.VUS || 5), duration: __ENV.DUR || '3m' },
  },
  summaryTrendStats: ['avg', 'min', 'med', 'p(90)', 'p(95)', 'p(99)', 'max', 'count'],
};

let csrf = null;
function signIn() {
  const u = users[(__VU - 1) % users.length];
  const s = Date.now();
  const r = http.post(`${BASE}/api/auth/login`, JSON.stringify({ email: u.email, password: u.password }),
    { headers: { 'content-type': 'application/json' }, tags: { step: 'login' } });
  if (r.status !== 200) { if (r.status === 429) s429.add(1); return false; }
  http.get(`${BASE}/bi/login/`, { redirects: 10, tags: { step: 'superset_login' } });
  const t = http.get(`${BASE}/bi/api/v1/security/csrf_token/`, { tags: { step: 'csrf' } });
  if (t.status !== 200) return false;
  csrf = t.json('result');
  signin.add(Date.now() - s);
  return true;
}

export default function () {
  if (!csrf && !signIn()) { sleep(5); return; }
  const q = __ENV.SEQ ? queries[__ITER % queries.length] : queries[Math.floor(Math.random() * queries.length)];
  if (__ENV.SEQ && __ITER >= queries.length) { sleep(1); return; }
  const body = Object.assign({}, q.body);
  if (FORCE) body.force = true;
  const r = http.post(`${BASE}${q.url}`, JSON.stringify(body), {
    headers: { 'content-type': 'application/json', 'x-csrftoken': csrf, referer: `${BASE}/bi/superset/dashboard/${q.dashboard}/` },
    tags: { step: 'chart', dashboard: String(q.dashboard) }, timeout: '180s',
  });
  chart.add(r.timings.duration, { dashboard: String(q.dashboard) });
  if (r.status === 429) s429.add(1);
  if (r.status >= 500) s5xx.add(1);
  if (r.status === 0) timeouts.add(1);
  if (r.status === 401) csrf = null;
  if (__ENV.DEBUG && (r.status !== 200 || __ENV.SEQ)) console.log('Q', __ITER, r.status, q.dashboard, Math.round(r.timings.duration), r.status === 200 ? '' : String(r.body).slice(0, 120));
  chartOk.add(check(r, { 'chart 200': (x) => x.status === 200 }));
  sleep(THINK);
}
