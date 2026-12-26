/**
 * Numbers, amounts, dates, times and units in the words they are spoken with. The voice
 * reads plain numbers itself, but it reads ₹2,45,000 as "245 thousand": Indian amounts are
 * put in lakh and crore here. Pure (`app/tests/spokenText.test.ts`).
 */

const MONTHS = [
  'January', 'February', 'March', 'April', 'May', 'June', 'July',
  'August', 'September', 'October', 'November', 'December',
];

/** A whole number in the Indian system: 245000 is "2 lakh 45 thousand". */
export function indianWords(digits: string): string {
  const clean = digits.replace(/^0+(?=\d)/, '');
  if (clean === '0') return '0';
  const crore = clean.length > 7 ? clean.slice(0, -7) : '';
  const rest = clean.slice(-7).padStart(7, '0');
  const parts: string[] = [];
  if (crore) parts.push(`${crore.length > 7 ? indianWords(crore) : crore} crore`);
  const lakh = Number(rest.slice(0, 2));
  const thousand = Number(rest.slice(2, 4));
  const last = Number(rest.slice(4));
  if (lakh > 0) parts.push(`${lakh} lakh`);
  if (thousand > 0) parts.push(`${thousand} thousand`);
  if (last > 0) parts.push(String(last));
  return parts.join(' ');
}

const SCALES: Record<string, string> = {
  k: 'thousand', thousand: 'thousand',
  l: 'lakh', lac: 'lakh', lacs: 'lakh', lakh: 'lakh', lakhs: 'lakh',
  cr: 'crore', crs: 'crore', crore: 'crore', crores: 'crore',
  m: 'million', mn: 'million', million: 'million',
  b: 'billion', bn: 'billion', billion: 'billion',
};
const SCALE = '(?:\\s?(lakhs?|lacs?|crores?|crs?|thousand|million|mn|billion|bn|[kKLMB])(?![A-Za-z])\\.?)?';
const AMOUNT = '(\\d[\\d,]*)(\\.\\d+)?';
const RUPEE = '(?:₹|\\bRs\\.?|\\bINR)\\s?';

const RUPEE_RANGE = new RegExp(`${RUPEE}${AMOUNT}${SCALE}\\s?(?:-|–|—|\\bto\\b)\\s?(?:${RUPEE})?${AMOUNT}${SCALE}`, 'gi');
const RUPEE_AMOUNT = new RegExp(`(^|[\\s(])?([-−])?${RUPEE}([-−])?${AMOUNT}${SCALE}(?:/-)?`, 'gi');

/** One amount without its currency: words, and whether it is exactly one. */
function amountWords(whole: string, fraction: string | undefined, scale: string | undefined): string {
  const digits = whole.replace(/,/g, '');
  const scaled = scale ? SCALES[scale.toLowerCase()] : undefined;
  if (scaled) return `${digits}${fraction ?? ''} ${scaled}`;
  return indianWords(digits);
}

function rupees(whole: string, fraction: string | undefined, scale: string | undefined): string {
  const words = amountWords(whole, fraction, scale);
  if (scale) return `${words} rupees`;
  const unit = words === '1' ? 'rupee' : 'rupees';
  const paise = fraction ? Number(fraction.slice(1, 3).padEnd(2, '0')) : 0;
  if (paise === 0) return `${words} ${unit}`;
  const coins = `${paise} paise`;
  return words === '0' ? coins : `${words} ${unit} and ${coins}`;
}

function spokenRupees(text: string): string {
  return text
    .replace(RUPEE_RANGE, (_all, w1: string, f1: string | undefined, s1: string | undefined, w2: string, f2: string | undefined, s2: string | undefined) => (
      // "₹5-10 lakh": the scale is said once, after both.
      `${s1 || !s2 ? amountWords(w1, f1, s1) : `${w1.replace(/,/g, '')}${f1 ?? ''}`} to ${rupees(w2, f2, s2)}`
    ))
    .replace(RUPEE_AMOUNT, (_all, before: string | undefined, minus1: string | undefined, minus2: string | undefined, whole: string, fraction: string | undefined, scale: string | undefined) => (
      `${before ?? ''}${minus1 || minus2 ? 'minus ' : ''}${rupees(whole, fraction, scale)}`
    ))
    // Without a sign, digits grouped the Indian way are still lakhs and crores.
    .replace(/(?<![\d,.])\d{1,2}(?:,\d{2})+,\d{3}(?![\d,])/g, all => indianWords(all.replace(/,/g, '')));
}

function validDate(year: number, month: number, day: number): boolean {
  if (month < 1 || month > 12 || day < 1) return false;
  return day <= new Date(Date.UTC(year, month, 0)).getUTCDate();
}

/** Dates in digits, day first as in India; month first only where the day cannot be. */
function spokenDates(text: string): string {
  const say = (all: string, y: number, m: number, d: number) => (validDate(y, m, d) ? `${d} ${MONTHS[m - 1]} ${y}` : all);
  return text
    .replace(/\b(\d{4})-(\d{2})-(\d{2})(?:T[\d:.]+Z?)?\b/g, (all, y, m, d) => say(all, Number(y), Number(m), Number(d)))
    .replace(/(?<![\d/.-])(\d{1,2})([/.-])(\d{1,2})\2(\d{4})(?![\d/-])/g, (all, a, _sep, b, y) => {
      const [first, second, year] = [Number(a), Number(b), Number(y)];
      return second > 12 ? say(all, year, first, second) : say(all, year, second, first);
    });
}

/** 24-hour times as they are said: 14:30 is "2:30 PM", 09:00 is "9 AM". */
function spokenTimes(text: string): string {
  return text.replace(/(?<![\d:])([01]?\d|2[0-3]):([0-5]\d)(?::[0-5]\d)?(?![\d:])(\s?[ap]\.?m\b\.?)?/gi, (_all, h: string, m: string, half: string | undefined) => {
    const hour = Number(h);
    const suffix = half ? (/p/i.test(half) ? 'PM' : 'AM') : hour >= 12 ? 'PM' : 'AM';
    const shown = hour % 12 === 0 ? 12 : hour % 12;
    return `${shown}${m === '00' ? '' : `:${m}`} ${suffix}`;
  });
}

/** Units after a number: one, and more than one. */
const UNITS: Record<string, [string, string]> = {
  'km/h': ['kilometre per hour', 'kilometres per hour'],
  kmph: ['kilometre per hour', 'kilometres per hour'],
  'm/s': ['metre per second', 'metres per second'],
  km: ['kilometre', 'kilometres'],
  cm: ['centimetre', 'centimetres'],
  mm: ['millimetre', 'millimetres'],
  kg: ['kilogram', 'kilograms'],
  mg: ['milligram', 'milligrams'],
  ml: ['millilitre', 'millilitres'],
  mL: ['millilitre', 'millilitres'],
  ms: ['millisecond', 'milliseconds'],
  KB: ['kilobyte', 'kilobytes'],
  kB: ['kilobyte', 'kilobytes'],
  MB: ['megabyte', 'megabytes'],
  GB: ['gigabyte', 'gigabytes'],
  TB: ['terabyte', 'terabytes'],
  Mbps: ['megabit per second', 'megabits per second'],
  GHz: ['gigahertz', 'gigahertz'],
  MHz: ['megahertz', 'megahertz'],
  Hz: ['hertz', 'hertz'],
  kWh: ['kilowatt hour', 'kilowatt hours'],
  kW: ['kilowatt', 'kilowatts'],
  MW: ['megawatt', 'megawatts'],
  '°C': ['degree Celsius', 'degrees Celsius'],
  '°F': ['degree Fahrenheit', 'degrees Fahrenheit'],
  '°': ['degree', 'degrees'],
  'sq ft': ['square foot', 'square feet'],
  'sq. ft.': ['square foot', 'square feet'],
  'sq m': ['square metre', 'square metres'],
  'm²': ['square metre', 'square metres'],
  'm³': ['cubic metre', 'cubic metres'],
  hrs: ['hour', 'hours'],
  hr: ['hour', 'hours'],
  mins: ['minute', 'minutes'],
  min: ['minute', 'minutes'],
  secs: ['second', 'seconds'],
  sec: ['second', 'seconds'],
};
const UNIT_NAMES = Object.keys(UNITS)
  .sort((a, b) => b.length - a.length)
  .map(unit => unit.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&'))
  .join('|');
const UNIT = new RegExp(`(\\d[\\d,]*(?:\\.\\d+)?)\\s?(${UNIT_NAMES})(?![A-Za-z²³])`, 'g');
const PER = new RegExp(`\\b(rupees|paise|${[...new Set(Object.values(UNITS).flat())].join('|')})\\s?/\\s?(?=[a-z])`, 'gi');

function spokenUnits(text: string): string {
  return text.replace(UNIT, (_all, number: string, unit: string) => `${number} ${UNITS[unit][number === '1' ? 0 : 1]}`);
}

/** Every number in `sentence` that the voice would read wrongly, in words it reads well. */
export function spokenNumbers(sentence: string): string {
  let text = spokenTimes(spokenDates(spokenRupees(sentence)));
  text = text.replace(/(\d)\s?[-–]\s?(\d+(?:\.\d+)?)\s?%/g, '$1 to $2 percent');
  text = text.replace(/(\d)\s?%/g, '$1 percent');
  // "45 thousand rupees/month", "20 km/day".
  return spokenUnits(text).replace(PER, '$1 per ');
}
