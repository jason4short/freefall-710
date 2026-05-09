use libm::logf;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

pub enum ThermistorType {
    BoardNTC,
    MeatProbe
}

pub fn degrees_c_to_f(c: f32) -> f32 {
    ((c * 9.0) / 5.0) + 32.0
}

pub fn degrees_f_to_c(f: f32) -> f32 {
    ((f - 32.0) * 5.0) / 9.0

}

pub fn adc_to_degrees_c(adc_val: u16, therm_type: ThermistorType) -> f32 {
    match therm_type {
        ThermistorType::BoardNTC => {
            resistance_to_c(adc_to_resistance(adc_val, 10000.0), 3230.0, 25.0, 10000.0)
        },
        ThermistorType::MeatProbe => {
            resistance_to_c(adc_to_resistance(adc_val, 47000.0), 4079.0, -13.33, 1592000.0)
        }
    }
}

fn adc_to_resistance(adc_val: u16, r_high: f32) -> f32 {
    ((r_high * adc_val as f32) / (((adc_val as i32) - 4096) as f32)) * -1.0
}

fn resistance_to_c(r: f32, beta: f32, t0: f32, r0: f32) -> f32 {
    (1.0 / ((1.0 / (t0 + 273.15)) + ((1.0 / beta) * logf(r / r0)))) - 273.15
}

