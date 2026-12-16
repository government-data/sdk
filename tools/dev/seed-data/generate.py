"""The synthetic rows of Confiar's tables (a dev tool, never an entity's
data): the builders of the advisors, natural persons, companies and their
transactions, from a seeded random generator, so the same seed gives the
same rows. fill.py writes them into the tables Confiar's seed made.

Values are plausible and fictitious: names from short lists (vocab.py),
documents and phones random, e-mails at example.com/.org/.net or .invalid
domains. Faults are made on purpose so the rules and the dashboards have
something to show: zero incomes, expenses above income, filler e-mails
(notiene@...), invalid CIIU codes, salary outliers, advisors' codes that
do not exist, active clients without transactions and inactive ones with
them.

Moved from Confiar's seed/generate.py (the seed there now makes the tables
only): the same builders, in the same order, give the same rows.
"""
import random
import sys
from datetime import date, timedelta
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vocab as V  # noqa: E402

CUT = date(2026, 11, 30)  # the source's own cut date (FecCorte, SourceCut)
SMMLV = 1_423_500
GROUP = {"ASALARIADO": "salaried", "EMPLEADO INFORMAL": "salaried", "EMPLEADO DOMESTICO": "salaried",
         "TRABAJO ASOCIADO": "salaried", "JUBILADO/PENSIONADO": "retired",
         "RENTISTA DE CAPITAL": "rentier", "AMA DE CASA": "none", "ESTUDIANTE": "none",
         "DESEMPLEADO": "none", "MENOR": "none"}
YES_NO = {"contratoeeuu", "permanenciaeeuu", "manejamoneext", "manejatin", "giroexterior",
          "pagaindcccio", "propiedadraiz", "regcamaraccio", "reqvisita", "vehiculo",
          "monedaextranjera", "pagweb", "baliniciacion", "exppublicapeps", "idexppublicapep",
          "cargopeps", "cargopep"}
# Columns the entity keeps as numbers though the catalog reads them as text
# (ids and codes): their tables have the entity's types, their values are
# made as text (fill.py reads a column's kind from its type, these aside).
ENTITY_TYPES = {"idclientesnaturales": "INTEGER", "idclientesjuridicas": "INTEGER",
                "iddetalladooperaciones": "INTEGER", "codigoescalaasesor": "INTEGER",
                "codempresa": "INTEGER", "perjuridica": "INTEGER", "regcamcomercio": "INTEGER",
                "codpaistransaccion": "DOUBLE"}


class Gen:
    def __init__(self, seed: int):
        self.r = random.Random(seed)

    def pick(self, pairs):
        values = [p[0] for p in pairs]
        weights = [p[-1] for p in pairs]
        return self.r.choices(values, weights)[0]

    def chance(self, p: float) -> bool:
        return self.r.random() < p

    def day(self, start: date, end: date) -> date:
        return start + timedelta(days=self.r.randrange((end - start).days + 1))

    def joined(self) -> date:
        """A join date in 2018-2026, more in later years."""
        year = self.pick([(y, w) for y, w in zip(range(2018, 2027), (6, 7, 8, 9, 11, 12, 14, 16, 17))])
        end = CUT if year == 2026 else date(year, 12, 31)
        return self.day(date(year, 1, 1), end)

    def person(self) -> tuple[str, str, str]:
        r = self.r
        return r.choice(V.FIRST_NAMES), r.choice(V.SURNAMES), r.choice(V.SURNAMES)

    def full_name(self) -> str:
        first, last1, last2 = self.person()
        return f"{first} {last1} {last2}"

    def document(self, used: set, low: int = 10_000_000, high: int = 1_299_999_999) -> str:
        while True:
            doc = str(self.r.randrange(low, high))
            if doc not in used:
                used.add(doc)
                return doc

    def mobile(self) -> str:
        if self.chance(0.03):
            return self.r.choice(["0000000000", "3", "123456", "300000000"])
        return "3" + str(self.r.randrange(0, 10**9)).zfill(9)

    def landline(self) -> str | None:
        return None if self.chance(0.3) else "60" + str(self.r.randrange(4, 9)) + str(self.r.randrange(10**6, 10**7))

    def address(self) -> str:
        r = self.r
        kind = r.choice(["CL", "CR", "AV", "DG", "TV"])
        return f"{kind} {r.randrange(1, 120)} # {r.randrange(1, 99)}-{r.randrange(1, 99)}"

    def company(self) -> str:
        return f"{self.r.choice(V.COMPANY_KINDS)} {self.r.choice(V.COMPANY_WORDS)} {self.pick(V.COMPANY_FORMS)}"

    def email(self, first: str, last: str, n: int) -> str | None:
        if self.chance(0.08):
            return self.pick(V.FILLER_EMAILS)
        if self.chance(0.02):
            return None
        if self.chance(0.01):
            return f"{first.lower()}.{last.lower()}{n}example.com"  # malformed on purpose
        local = f"{first}.{last}{n % 1000}".lower().replace("ñ", "n")
        return f"{local}@{self.pick(V.EMAIL_DOMAINS)}"

    def ciiu(self, group: str) -> tuple[str | None, str | None]:
        if self.chance(0.01):
            return None, None
        if self.chance(0.035):
            return self.pick(V.INVALID_CIIU), None
        return self.pick([((c, d), w) for c, d, w in V.CIIU_BY_GROUP[group]])

    def amount(self, median: float, spread: float = 0.8) -> float:
        return round(median * self.r.lognormvariate(0, spread), -3)


def generic(g: Gen, column: str, kind: str, natural: bool):
    """A value for a column no builder sets, by its name and type."""
    c, r = column, g.r
    if kind == "date":
        return g.day(date(2015, 1, 1), CUT) if g.chance(0.6) else None
    if kind == "number":
        return g.amount(800_000, 1.2) if g.chance(0.5) else 0.0
    if c in YES_NO:
        return "SI" if g.chance(0.04) else "NO"
    if c.startswith(("ciu", "refciudad", "cenpoblado")):
        return r.choice(V.CITIES)[0]
    if c.startswith("depto"):
        return r.choice(V.CITIES)[1]
    if c.startswith("codciu"):
        return r.choice(V.CITIES)[2]
    if c.startswith("dir"):
        return g.address()
    if c.startswith(("tel", "reftelefono")):
        return g.landline() if "res" in c else g.mobile()
    if c.startswith(("famnombre", "refnombre", "nomsocio")):
        return g.full_name()
    if c.startswith(("famnit", "nitsocio")):
        return str(r.randrange(10_000_000, 1_299_999_999))
    if c.startswith("famparente"):
        return r.choice(V.FAMILY)
    if c.startswith("refrelacion"):
        return r.choice(V.REFERENCE)
    if c.startswith(("pais", "nacionalidad")):
        return "COLOMBIA" if g.chance(0.97) else "ESTADOS UNIDOS"
    fixed = {
        "estado": [("ACTIVO", 80), ("INACTIVO", 15), ("RETIRADO", 5)],
        "estadocivil": V.MARITAL, "niveducativo": V.EDUCATION, "tipvivienda": V.HOUSING,
        "sexo": [("F", 52), ("M", 48)], "idriesgolavado": [("BAJO", 85), ("MEDIO", 12), ("ALTO", 3)],
        "correspondencia": [("RESIDENCIA", 60), ("OFICINA", 15), ("CORREO ELECTRONICO", 25)],
        "segsocial": [("CONTRIBUTIVO", 65), ("SUBSIDIADO", 30), ("NINGUNO", 5)],
        "contrato": [("INDEFINIDO", 50), ("FIJO", 30), ("PRESTACION DE SERVICIOS", 15), ("OBRA LABOR", 5)],
        "ubicacion": [("URBANA", 85), ("RURAL", 15)], "tipolocal": [("PROPIO", 40), ("ARRENDADO", 60)],
        "clasesocied": [("SAS", 70), ("LTDA", 15), ("SA", 10), ("COOPERATIVA", 5)],
        "naturaleza": [("PRIVADA", 92), ("PUBLICA", 5), ("MIXTA", 3)],
        "cargosoc": [("REPRESENTANTE LEGAL", 70), ("GERENTE", 25), ("SOCIO", 5)],
        "cauingreso": [("AHORRO", 50), ("CREDITO", 35), ("SERVICIOS", 15)],
        "tipidnent": [("CC", 94), ("CE", 3), ("TI", 2), ("PA", 1)] if natural else [("NIT", 100)],
    }
    if c in fixed:
        return g.pick(fixed[c])
    if c == "profesion":
        return r.choice(V.PROFESSIONS)
    if c == "segmento":
        return r.choice(V.SEGMENTS)
    if c == "sector":
        return r.choice(V.SECTORS)
    if c in ("nombreemp",):
        return g.company() if g.chance(0.8) else None
    if c == "perjuridica":
        return str(r.randrange(1, 90_000_000))
    if c == "regcamcomercio":
        return str(r.randrange(1, 1_000_000)) if g.chance(0.9) else "0"
    if c in ("codempresa", "matmercantil", "resolucion"):
        return str(r.randrange(1000, 999999))
    if c in ("periodo",):
        return str(r.randrange(2019, 2027))
    return None  # passports, TIN, operations abroad: mostly empty


def advisors(g: Gen, n: int) -> list[dict]:
    used: set = set()
    rows = []
    for i in range(n):
        first, last1, last2 = g.person()
        office = g.r.choice(V.OFFICES)
        rows.append({
            "codigoescalaasesor": str(5000 + i), "estadoasesor": "ACTIVO" if g.chance(0.8) else "INACTIVO",
            "cedulaasesor": g.document(used), "nombreasesor": f"{first} {last1} {last2}",
            "cargoasesor": g.r.choice(V.ADVISOR_JOBS),
            "correoasesor": f"asesor{5000 + i}@example.com", "areaasesor": g.r.choice(V.ADVISOR_AREAS),
            "zonaasesor": float(g.r.randrange(1, 6)), "oficinaactualasesor": office[0],
            "nombreagenciaasesor": office[1]})
    return rows


def advisor_of(g: Gen, staff: list[dict]) -> tuple[str | None, str | None]:
    if g.chance(0.02):
        return None, None
    if g.chance(0.08):  # a code the advisors' master does not have
        return str(g.r.randrange(9000, 9999)), None
    a = g.r.choice(staff)
    return a["codigoescalaasesor"], a["nombreasesor"]


def office(g: Gen) -> tuple[str, str]:
    code = g.pick([(o[0], o[2]) for o in V.OFFICES])
    return code, next(o[1] for o in V.OFFICES if o[0] == code)


def incomes(g: Gen, activity: str, relation: str, stratum: float | None) -> dict:
    """Job title, salary and the income and expense totals of one person."""
    r, group = g.r, GROUP.get(activity, "independent")
    factor = {"DEUDOR": 1.2, "CODEUDOR": 1.1, "AHORRADOR": 0.85, "TERCERO": 0.7}.get(relation, 1.0)
    level = 0.75 + 0.1 * (stratum or 2)
    cargo, salary, other = None, None, 0.0
    if activity == "ASALARIADO":
        cargo, base = r.choice(V.JOBS)
        salary = SMMLV if g.chance(0.05) else max(SMMLV, g.amount(base * level, 0.2))
        if g.chance(0.007):
            salary *= r.uniform(4, 8)  # outliers for the boxplots
        cargo = None if g.chance(0.03) else cargo
    elif activity == "EMPLEADO DOMESTICO":
        cargo, salary = r.choice(V.DOMESTIC_JOBS), SMMLV if g.chance(0.6) else g.amount(1.2e6, 0.2)
    elif activity in ("EMPLEADO INFORMAL", "TRABAJO ASOCIADO"):
        cargo, salary = r.choice(V.INDEPENDENT_JOBS), g.amount(1.5e6 * level, 0.35)
    elif activity == "JUBILADO/PENSIONADO":
        cargo, salary = "PENSIONADO", g.amount(2.4e6 * level, 0.5)
    elif group == "none":
        cargo = activity if activity != "MENOR" else "ESTUDIANTE"
        cargo = None if g.chance(0.08) else cargo
    else:
        cargo = r.choice(V.INDEPENDENT_JOBS)
    if group == "none":
        total = 0.0 if g.chance(0.65) else g.amount(600_000, 0.5)
    elif salary is not None:
        other = g.amount(500_000, 0.9) if g.chance(0.3) else 0.0
        total = salary * factor + other
        salary = round(salary * factor, -3)
        if g.chance(0.02):
            total += r.choice([-1, 1]) * g.amount(300_000, 0.5)  # does not add up
    else:
        median = 6e6 if activity == "RENTISTA DE CAPITAL" else 2.3e6
        total = g.amount(median * factor * level, 0.9)
    if group != "none" and g.chance(0.04):
        total, salary, other = 0.0, None, 0.0  # an income earner with no income
    total = round(total, -3)
    expenses = (g.amount(500_000, 0.4) if g.chance(0.5) else 0.0) if total == 0 else (
        round(total * (r.uniform(1.05, 1.8) if g.chance(0.06) else r.uniform(0.35, 0.95)), -3))
    return {"cargo": cargo, "salario": salary, "otringresos": other, "totingresos": total,
            "totegresos": expenses}


def natural(g: Gen, i: int, used: set, staff: list[dict]) -> dict:
    r = g.r
    activity = g.pick(V.ACTIVITIES)
    relation = g.pick(V.RELATIONS)
    stratum = None if g.chance(0.02) else float(g.pick([(1, 20), (2, 35), (3, 25), (4, 12), (5, 5), (6, 3)]))
    first, last1, last2 = g.person()
    age = {"ESTUDIANTE": (18, 26), "MENOR": (10, 17), "JUBILADO/PENSIONADO": (57, 86)}.get(activity, (20, 70))
    born = CUT - timedelta(days=r.randrange(age[0] * 365, age[1] * 365))
    joined = g.joined()
    ciiu, detail = g.ciiu(GROUP.get(activity, "independent"))
    code, name = advisor_of(g, staff)
    office_code, office_name = office(g)
    assets = g.amount(45e6 * (stratum or 2) / 2, 1.1) if g.chance(0.7) else 0.0
    debts = round(assets * r.uniform(0, 0.7), -3)
    row = {
        "idclientesnaturales": str(100_000 + i), "nit": g.document(used),
        "nombre": f"{first} {last1} {last2}", "priapellido": last1, "sdoapellido": last2,
        "actlaboral": activity, "relacion": relation, "estrato": stratum,
        "fecnacimiento": born,
        "fecexpedicion": born + timedelta(days=18 * 365 + r.randrange(-30 if g.chance(0.01) else 5, 900)),
        "fecingreso": joined, "feccreacion": joined, "fecultactualiza": g.day(joined, CUT),
        "feccorte": CUT, "fecproceso": CUT,
        "fecingempresa": g.day(date(2000, 1, 1), joined) if GROUP.get(activity) == "salaried" else None,
        "ciiu": ciiu, "detciiu": detail, "oficina": office_code, "nomoficina": office_name,
        "idactivo": "SI" if g.chance(0.86) else "NO",
        "email": g.email(first, last1, i), "celular": g.mobile(),
        "codasesor": code, "asesor": name, "numhijos": float(r.choice([0, 0, 1, 1, 2, 2, 3, 4])),
        "peracargo": float(r.randrange(0, 5)), "totactivos": assets, "totpasivos": debts,
        "totpatrimonio": assets - debts, "salario": None, "periodo": float(CUT.year),
        "nrotrabajadores": 0.0, "asesoria": float(r.randrange(0, 3)),
    }
    row.update(incomes(g, activity, relation, stratum))
    return row


def legal(g: Gen, i: int, used: set, staff: list[dict]) -> dict:
    r = g.r
    company = g.company()
    financial = g.chance(0.08)
    ciiu, detail = g.ciiu("company")
    code, name = advisor_of(g, staff)
    office_code, office_name = office(g)
    first, last1, last2 = g.person()
    nit = g.document(used, 800_000_000, 999_999_999)
    row = {
        "idclientesjuridicas": str(700_000 + i), "nit": nit, "nombre": company,
        "sigla": "".join(w[0] for w in company.split()[:3]), "tipoperjur": "FINANCIERA" if financial else "NO FINANCIERA",
        "ciiu": ciiu, "detciiu": detail, "oficina": office_code, "nomoficina": office_name,
        "fecingreso": g.joined(), "feccorte": CUT, "fecproceso": CUT,
        "email": g.pick(V.FILLER_EMAILS) if g.chance(0.06) else f"contacto{700_000 + i}@{g.pick(V.EMAIL_DOMAINS)}",
        "celular": g.mobile(), "nomsocio": first, "apesocio": f"{last1} {last2}",
        "codasesor": code, "asesor": name, "cliidactivo": "SI" if g.chance(0.9) else "NO",
        "numtrabaja": float(int(r.lognormvariate(2.3, 1.1)) + 1), "actlabsoc": "ASALARIADO",
    }
    if financial:
        assets = g.amount(5e9, 1.2)
        row.update({"activostotales": assets, "pasivostotal": round(assets * r.uniform(0.5, 0.9), -3),
                    "totalegresos": g.amount(4e8, 1.0), "comisiones": g.amount(5e7, 1.0),
                    "interdescuentos": g.amount(2e8, 1.0)})
        row["patriminio"] = row["activostotales"] - row["pasivostotal"]
        for c in ("totingresosnofin", "totegresosnofin", "totactivosnofin", "totpasivosnofin", "totpatrimonofin"):
            row[c] = None
        return row
    income = 0.0 if g.chance(0.05) else g.amount(3.5e8, 1.6)
    assets = g.amount(8e8, 1.5)
    debts = round(assets * (r.uniform(1.02, 1.6) if g.chance(0.05) else r.uniform(0.1, 0.9)), -3)
    row.update({
        "totingresosnofin": income,
        "totegresosnofin": round(income * (r.uniform(1.02, 1.5) if g.chance(0.1) else r.uniform(0.6, 0.98)), -3),
        "totactivosnofin": assets, "totpasivosnofin": debts, "totpatrimonofin": assets - debts,
        "ingventasnetas": round(income * 0.85, -3), "ingresosfinanc": round(income * 0.15, -3)})
    for c in ("activostotales", "pasivostotal", "patriminio", "totalegresos"):
        row[c] = None
    return row


CHANNELS = [("OFICINA", 40), ("PORTAL WEB", 25), ("APP MOVIL", 25), ("CAJERO", 10)]


def transactions(g: Gen, clients: list[dict], active: str, most: int = 5):
    """DetalladoOperaciones over the year before the cut (the 365-day window
    of core decision 0100): most active clients have some, a few inactive
    ones too, so the transactions' rules have something to show. Each such
    client has 1 to `most` of them. Yields the rows one by one."""
    r = g.r
    for c in clients:
        if not g.chance(0.85 if c[active] == "SI" else 0.05):
            continue
        for _ in range(r.randrange(1, most + 1)):
            day = CUT - timedelta(days=r.randrange(1, 366))
            yield {
                "IdDetalladoOperaciones": None, "Nit": c["nit"],
                "Oficina": office(g)[0], "Canal": g.pick(CHANNELS), "Fecha": day, "FechaProceso": day,
                "Valor": g.amount(250_000, 1.0), "CodigoProducto": float(r.randrange(1, 40)),
                "TipoPersona": "NATURAL" if active == "idactivo" else "JURIDICA",
                "Hora": f"{r.randrange(6, 22):02d}:{r.randrange(60):02d}",
                "Ciudad": r.choice(V.CITIES)[0], "CodDaneCiudad": r.choice(V.CITIES)[2],
                "Documento": None, "Cuenta": None, "DirIP": None, "Direccion": None,
                "Numero_Contraparte": None, "Nombre_Contraparte": None,
            }
