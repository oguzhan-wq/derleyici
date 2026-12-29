cmake_minimum_required(VERSION 3.15)
project(tezgah_ornek LANGUAGES CXX)
add_executable(merhaba main.cpp)
target_compile_features(merhaba PRIVATE cxx_std_11)
