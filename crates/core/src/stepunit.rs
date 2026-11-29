//! The length unit a STEP file declares.
//!
//! A kernel is handed the document's numbers and knows nothing of its unit:
//! it writes them out and declares millimetres. For a document in another
//! unit that file would be the wrong size by the ratio between the two. The
//! numbers are right; the declaration is rewritten here to say what they are
//! in. The second reader then checks the file against the document's unit,
//! as it does for every export.

use crate::schema::{Failure, FailureCode, Res};
use serde_json::json;

/// What a kernel writes for millimetres, with the spaces taken out.
const MILLIMETRE: &str = "SI_UNIT(.MILLI.,.METRE.)";

fn wrong(why: &str) -> Failure {
    Failure::new(
        FailureCode::ExportValidationFailed,
        format!("the exported file's length unit could not be set: {why}"),
    )
}

/// The largest instance number in the file.
fn last_id(step: &str) -> u64 {
    let mut most = 0;
    let mut rest = step;
    while let Some(at) = rest.find('#') {
        rest = &rest[at + 1..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        most = most.max(digits.parse().unwrap_or(0));
    }
    most
}

/// The statements of a file that declare its length unit, as byte ranges, each from `#` to `;`.
fn declarations(step: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = step[from..].find("LENGTH_UNIT") {
        let at = from + at;
        let start = step[..at].rfind(';').map_or(0, |s| s + 1);
        let end = step[at..].find(';').map_or(step.len(), |e| at + e + 1);
        // One statement may say LENGTH_UNIT more than once; it is one declaration.
        if found.last() != Some(&(start, end)) {
            found.push((start, end));
        }
        from = end;
    }
    found
}

/// The file with its length unit declared as `unit`. The numbers are not touched.
pub fn declare(step: &str, unit: &str) -> Res<String> {
    if unit == "mm" {
        return Ok(step.to_string());
    }
    let mut out = String::with_capacity(step.len() + 512);
    let (mut copied, mut next, mut extra) = (0, last_id(step) + 1, String::new());
    let mut rewritten = 0;
    for (start, end) in declarations(step) {
        let statement = &step[start..end];
        let squeezed: String = statement.chars().filter(|c| !c.is_whitespace()).collect();
        // A unit a measure is given in elsewhere (an inch defined in millimetres) is left as it is.
        if !squeezed.contains(MILLIMETRE) || !squeezed.contains("NAMED_UNIT(*)") {
            continue;
        }
        let Some(id) = squeezed.strip_prefix('#').and_then(|s| s.split('=').next()) else {
            return Err(wrong("a unit declaration has no number"));
        };
        let body = match unit {
            "m" => "( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.) )".to_string(),
            "cm" => "( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.CENTI.,.METRE.) )".to_string(),
            "in" => {
                // An inch is said in STEP as 25.4 of a millimetre that the file also declares.
                let (measure, exponents, mm) = (next, next + 1, next + 2);
                next += 3;
                extra.push_str(&format!(
                    "#{measure} = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#{mm});\n\
                     #{exponents} = DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.);\n\
                     #{mm} = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n"
                ));
                format!("( CONVERSION_BASED_UNIT('INCH',#{measure}) LENGTH_UNIT() NAMED_UNIT(#{exponents}) )")
            }
            other => {
                return Err(wrong("the document's unit is not one a STEP file is written in")
                    .with(json!({ "unit": other })))
            }
        };
        out.push_str(&step[copied..start]);
        out.push_str(&format!("\n#{id} = {body};"));
        copied = end;
        rewritten += 1;
    }
    if rewritten == 0 {
        return Err(wrong("the kernel's file declares no length unit in the form expected"));
    }
    out.push_str(&step[copied..]);
    if extra.is_empty() {
        return Ok(out);
    }
    // New instances go at the end of the data section.
    let Some(end) = out.rfind("ENDSEC;") else {
        return Err(wrong("the file has no end of data section"));
    };
    out.insert_str(end, &extra);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#1 = CARTESIAN_POINT('',(1.,2.,3.));\n\
        #7 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#8,#9)) );\n\
        #8 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,\n  .METRE.) );\n\
        #9 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\nENDSEC;\nEND-ISO-10303-21;\n";

    #[test]
    fn millimetres_are_left_as_written_and_other_units_are_declared() {
        assert_eq!(declare(FILE, "mm").unwrap(), FILE);
        let metres = declare(FILE, "m").unwrap();
        assert!(
            metres.contains("#8 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.) );"),
            "{metres}"
        );
        assert!(metres.contains("#9 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );"));
        assert!(metres.contains("CARTESIAN_POINT('',(1.,2.,3.))"), "the numbers are not touched");
        assert!(declare(FILE, "cm").unwrap().contains("SI_UNIT(.CENTI.,.METRE.)"));
        assert_eq!(
            ringwright_stepcheck::inventory(&metres).is_ok(),
            ringwright_stepcheck::inventory(FILE).is_ok()
        );
    }

    #[test]
    fn an_inch_is_declared_as_so_many_millimetres() {
        let inches = declare(FILE, "in").unwrap();
        assert!(
            inches.contains(
                "#8 = ( CONVERSION_BASED_UNIT('INCH',#10) LENGTH_UNIT() NAMED_UNIT(#11) );"
            ),
            "{inches}"
        );
        assert!(inches.contains("#10 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#12);"));
        assert!(inches
            .contains("#12 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\nENDSEC;"));
    }

    #[test]
    fn a_file_with_no_unit_to_set_is_refused() {
        let none = FILE.replace(".MILLI.", "$");
        assert_eq!(declare(&none, "m").unwrap_err().code, FailureCode::ExportValidationFailed);
        assert_eq!(declare(FILE, "furlong").unwrap_err().code, FailureCode::ExportValidationFailed);
    }
}
