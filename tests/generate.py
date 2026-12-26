"""Synthetic fields for the gridded-data reader and plot tests. No observed data."""
from pathlib import Path
import numpy as np
from netCDF4 import Dataset

out = Path(__file__).parent / 'data'
out.mkdir(exist_ok=True)

def axis(ds, name, values, standard_name, units):
    ds.createDimension(name, len(values))
    v = ds.createVariable(name, values.dtype, (name,))
    v[:] = values
    v.standard_name, v.units = standard_name, units
    return v

def time_axis(ds, values, units, period=None):
    t = axis(ds, 'time', values, 'time', units)
    t.calendar = 'proleptic_gregorian'
    if period:
        ds.createDimension('nv', 2)
        t.bounds = 'time_bounds'
        bounds = ds.createVariable(t.bounds, values.dtype, ('time', 'nv'))
        bounds[:] = np.column_stack((values, values + period))
        bounds.units = units

# Distinct zonal, meridional, vertical and temporal variation in a periodic field.
lon = np.arange(64) * 5.625
lat = -87.1875 + np.arange(32) * 5.625
levels = np.array([850, 925, 1000])
hours = 6 * np.arange(8)
h, p, x, y = np.ix_(hours, levels, np.deg2rad(lon), np.deg2rad(lat))
temp = (302. + (p-1000.) / 15. - 52. * np.sin(y)**2
        + 7. * np.cos(x-0.04*h) * np.cos(y)
        + 3. * np.sin(2.*x+3.*y-0.08*h) + 0.05*h).astype('f4')
daily = temp.astype('f8').reshape(2, 4, 3, 64, 32).mean(axis=1).astype('f4')
for name, data, period in [('temp_6h', temp, None), ('temp_day', daily, 24)]:
    with Dataset(out / f'{name}.nc', 'w') as ds:
        ds.title = 'Synthetic temperature field for Viloka tests'
        time_axis(ds, hours if period is None else hours[::4], 'hours since 2022-12-31', period)
        axis(ds, 'plev', levels, 'air_pressure', 'hPa').positive = 'down'
        axis(ds, 'lon', lon, 'longitude', 'degrees_east')
        axis(ds, 'lat', lat, 'latitude', 'degrees_north')
        v = ds.createVariable('t', 'f4', ('time', 'plev', 'lon', 'lat'), zlib=True, fill_value=np.nan)
        v.units, v.standard_name, v.long_name = 'K', 'air_temperature', 'Temperature'
        v.cell_methods = 'time: point' if period is None else 'time: mean (interval: 6 hours)'
        v[:] = data

# A compact rain cell on an otherwise dry grid. Peak intensity changes with time.
t, y, x = np.ogrid[:2,:100,:100]
rain = np.maximum(0, (1 + t) * (1000 - (x - 28 - 6*t)**2 - (y - 58)**2) / 100.).astype('f4')
with Dataset(out / 'rain_30m.nc', 'w') as ds:
    ds.title = 'Synthetic precipitation field for Viloka tests'
    time_axis(ds, np.array([0, 1800], dtype='i4'), 'seconds since 2024-06-01', 1800)
    axis(ds, 'lon', (90.05 + np.arange(100) * 0.1).astype('f4'), 'longitude', 'degrees_east')
    axis(ds, 'lat', (0.05 + np.arange(100) * 0.1).astype('f4'), 'latitude', 'degrees_north')
    v = ds.createVariable('precipitation', 'f4', ('time','lat','lon'), zlib=True, fill_value=-9999.9)
    v.units, v.long_name, v.cell_methods = 'mm/hr', 'Half-hourly precipitation rate', 'time: mean'
    v[:] = rain
print(temp[0,0,3,2],temp[7,2,60,21],np.sum(rain[1]==0),rain[1,60,21])
