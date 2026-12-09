// login.js: sign-ins under load on the test installation. Each iteration is one person's visit:
// the core's sign-in, its session read back, quality's page and API through the core's
// forward-auth (no second sign-in), then the SSO into Superset (/bi/login/, OIDC against
// the core) and into Grafana (/grafana/login/generic_oauth), each checked by a call that
// needs that module's session, and the core's sign-out.
//
//   k6 run -e USERS=users.json -e BASE=https://pilot.example.org -e PROFILE=ramp login.js
//
// USERS is a JSON list of {email, password} (0600, never printed).
import http from 'k6/http';
import { check } from 'k6';
import { Trend, Rate, Counter } from 'k6/metrics';

const BASE = __ENV.BASE; if (!BASE) throw new Error('set -e BASE=https://<domain>');
const users = JSON.parse(open(__ENV.USERS));
const MODULES = (__ENV.MODULES || 'quality,superset,grafana').split(',');

const t = {
  login: new Trend('step_login', true),
  me: new Trend('step_me', true),
  quality: new Trend('step_quality_sso', true),
  superset: new Trend('step_superset_sso', true),
  grafana: new Trend('step_grafana_sso', true),
  logout: new Trend('step_logout', true),
  visit: new Trend('visit_total', true),
};
const ok = {
  login: new Rate('ok_login'),
  quality: new Rate('ok_quality_sso'),
  superset: new Rate('ok_superset_sso'),
  grafana: new Rate('ok_grafana_sso'),
};
const status429 = new Counter('status_429');
const status5xx = new Counter('status_5xx');

const profiles = {
  smoke: { executor: 'per-vu-iterations', vus: 2, iterations: 2 },
  ramp: {
    executor: 'ramping-vus', startVUs: 1,
    stages: [
      { duration: '1m', target: 10 }, { duration: '2m', target: 10 },
      { duration: '1m', target: 25 }, { duration: '2m', target: 25 },
      { duration: '1m', target: 50 }, { duration: '2m', target: 50 },
      { duration: '1m', target: 100 }, { duration: '2m', target: 100 },
      { duration: '30s', target: 0 },
    ],
  },
  burst: { executor: 'shared-iterations', vus: Number(__ENV.VUS || 100), iterations: Number(__ENV.ITER || 100), maxDuration: '10m' },
  steady: { executor: 'constant-vus', vus: Number(__ENV.VUS || 25), duration: __ENV.DUR || '3m' },
};

export const options = {
  scenarios: { main: profiles[__ENV.PROFILE || 'smoke'] },
  insecureSkipTLSVerify: false,
  summaryTrendStats: ['avg', 'min', 'med', 'p(90)', 'p(95)', 'p(99)', 'max', 'count'],
  discardResponseBodies: false,
};

function count(r) {
  if (r.status === 429) status429.add(1);
  if (r.status >= 500) status5xx.add(1);
}

export default function () {
  const u = users[(__VU * 7919 + __ITER) % users.length];
  const jar = http.cookieJar();
  jar.clear(BASE);
  const start = Date.now();

  let r = http.post(`${BASE}/api/auth/login`, JSON.stringify({ email: u.email, password: u.password }),
    { headers: { 'content-type': 'application/json' }, tags: { step: 'login' } });
  count(r);
  t.login.add(r.timings.duration);
  const logged = check(r, { 'login 200': (x) => x.status === 200 });
  ok.login.add(logged);
  if (!logged) return;

  r = http.get(`${BASE}/api/auth/me`, { tags: { step: 'me' } });
  count(r); t.me.add(r.timings.duration);
  check(r, { 'me 200': (x) => x.status === 200 });

  if (MODULES.includes('quality')) {
    const s = Date.now();
    const a = http.get(`${BASE}/quality/`, { tags: { step: 'quality_page' } });
    const b = http.get(`${BASE}/quality/api/quality/datasets`, { tags: { step: 'quality_api' } });
    count(a); count(b);
    t.quality.add(Date.now() - s);
    ok.quality.add(check(b, { 'quality api 200': (x) => x.status === 200 }));
  }
  if (MODULES.includes('superset')) {
    const s = Date.now();
    const a = http.get(`${BASE}/bi/login/`, { tags: { step: 'superset_login' }, redirects: 10 });
    count(a);
    const b = http.get(`${BASE}/bi/api/v1/me/`, { tags: { step: 'superset_me' } });
    count(b);
    t.superset.add(Date.now() - s);
    ok.superset.add(check(b, { 'superset me 200': (x) => x.status === 200 }));
  }
  if (MODULES.includes('grafana')) {
    const s = Date.now();
    const a = http.get(`${BASE}/grafana/login/generic_oauth`, { tags: { step: 'grafana_login' }, redirects: 10 });
    count(a);
    const b = http.get(`${BASE}/grafana/api/user`, { tags: { step: 'grafana_user' } });
    count(b);
    t.grafana.add(Date.now() - s);
    ok.grafana.add(check(b, { 'grafana user 200': (x) => x.status === 200 }));
  }
  const csrf = (jar.cookiesForURL(BASE).csrf || [''])[0];
  r = http.post(`${BASE}/api/auth/logout`, null, { headers: { 'x-csrf-token': csrf }, tags: { step: 'logout' } });
  count(r); t.logout.add(r.timings.duration);
  t.visit.add(Date.now() - start);
}
